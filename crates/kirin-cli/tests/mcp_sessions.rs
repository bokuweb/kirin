use kirin_core::*;
use kirin_store::FileStore;
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn scope(principal: &str, tenant: &str, session: &str) -> Scope {
    Scope::try_new(ScopeData {
        principal: principal.into(),
        tenant: tenant.into(),
        session: session.into(),
    })
    .unwrap()
}
async fn save(store: &FileStore, scope: &Scope, expected: u64, text: &str) {
    save_messages(store, scope, expected, &[text]).await;
}
async fn save_messages(store: &FileStore, scope: &Scope, expected: u64, texts: &[&str]) {
    store
        .save(
            &scope.key().unwrap(),
            expected,
            &Checkpoint::try_new(CheckpointData {
                session_scope: Some(scope.clone()),
                messages: texts
                    .iter()
                    .map(|text| {
                        Message::try_new(MessageData::User {
                            text: (*text).into(),
                        })
                        .expect("valid message")
                    })
                    .collect(),
                ..Default::default()
            })
            .unwrap(),
        )
        .await
        .unwrap();
}
struct Wire {
    child: tokio::process::Child,
    input: tokio::process::ChildStdin,
    output: BufReader<tokio::process::ChildStdout>,
}
impl Wire {
    async fn try_new(config: &std::path::Path) -> Self {
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"))
            .arg("mcp")
            .arg("--config")
            .arg(config)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut wire = Self {
            child,
            input,
            output,
        };
        assert!(wire.request(0, "initialize", json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"session-test","version":"1"}})).await.get("result").is_some());
        wire.input
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .await
            .unwrap();
        wire
    }
    async fn request(&mut self, id: u32, method: &str, params: Value) -> Value {
        self.input
            .write_all(
                format!(
                    "{}\n",
                    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut line = String::new();
        assert!(
            tokio::time::timeout(Duration::from_secs(15), self.output.read_line(&mut line))
                .await
                .expect("MCP deadline")
                .unwrap()
                > 0
        );
        let result: Value =
            serde_json::from_str(&line).expect("stdout contains only complete MCP JSON");
        assert_eq!(result["id"], id);
        result
    }
    async fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.request(1, "tools/call", json!({"name":name,"arguments":arguments}))
            .await
    }
    async fn close(mut self) {
        drop(self.input);
        drop(self.output);
        assert!(
            tokio::time::timeout(Duration::from_secs(15), self.child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
}
fn content(response: &Value) -> &Value {
    assert!(response.get("error").is_none(), "{response}");
    assert_ne!(response["result"]["isError"], true, "{response}");
    &response["result"]["structuredContent"]
}
fn tree(root: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            for (relative, bytes) in tree(&path) {
                out.insert(
                    std::path::PathBuf::from(path.file_name().unwrap()).join(relative),
                    bytes,
                );
            }
        } else {
            out.insert(
                path.file_name().unwrap().into(),
                std::fs::read(path).unwrap(),
            );
        }
    }
    out
}
fn config(root: &std::path::Path, state: &std::path::Path) -> std::path::PathBuf {
    let path = root.join("config.json");
    let body = json!({
        "host":{"principal":"alice","tenant":"team","system":"Help"},
        "model":{"endpoint":"http://127.0.0.1:1/chat","model":"offline"},
        "state_dir":state,
        "include_default_skill_roots":false
    });
    std::fs::write(&path, serde_json::to_vec(&body).unwrap()).unwrap();
    path
}
#[tokio::test]
async fn configured_mcp_exposes_scoped_read_only_queries_and_pinned_history() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let store = FileStore::try_new(&state).unwrap();
    let owned = scope("alice", "team", "saved");
    for (revision, text) in ["needle before compaction", "summary needle"]
        .iter()
        .enumerate()
    {
        save(&store, &owned, revision as u64, text).await;
    }
    save_messages(&store, &owned, 2, &["needle current", "needle extra"]).await;
    save(
        &store,
        &scope("mallory", "team", "private"),
        0,
        "needle secret",
    )
    .await;
    save(
        &store,
        &scope("alice", "other", "private"),
        0,
        "needle secret",
    )
    .await;
    let _lease = store.acquire(&owned.key().unwrap()).await.unwrap();
    let config = config(root.path(), &state);
    let mut wire = Wire::try_new(&config).await;
    let before = tree(&state);
    let listed = wire.request(2, "tools/list", json!({})).await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 11);
    for name in [
        "kirin_session_observe",
        "kirin_session_observe_many",
        "kirin_session_get",
        "kirin_session_list",
        "kirin_session_list_live",
        "kirin_session_search",
        "kirin_session_search_messages",
        "kirin_session_search_live",
        "kirin_session_search_messages_live",
        "kirin_session_history",
    ] {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert_eq!(tool["annotations"]["openWorldHint"], false);
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }
    let list = wire.call("kirin_session_list", json!({})).await;
    let sessions = content(&list)["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["scope"]["session"], "saved");
    let logical = wire
        .call("kirin_session_list_live", json!({"persisted":true}))
        .await;
    let records = content(&logical)["sessions"].as_array().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["scope"]["session"], "saved");
    assert_eq!(records[0]["live"], false);
    assert_eq!(records[0]["persisted"], true);
    assert!(
        content(
            &wire
                .call("kirin_session_list_live", json!({"live":true}))
                .await
        )["sessions"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let got = wire
        .call("kirin_session_get", json!({"session":"saved","revision":1}))
        .await;
    assert_eq!(content(&got)["checkpoint"]["revision"], 1);
    let observed = wire
        .call("kirin_session_observe", json!({"session":"saved"}))
        .await;
    assert_eq!(content(&observed)["source"], "durable");
    assert_eq!(content(&observed)["scope"]["session"], "saved");
    let batch = wire
        .call(
            "kirin_session_observe_many",
            json!({"sessions":["saved","missing","saved"],"concurrency":2}),
        )
        .await;
    let entries = content(&batch)["sessions"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["scope"]["session"], "saved");
    assert_eq!(entries[0]["status"], "fulfilled");
    assert_eq!(entries[0]["observation"]["source"], "durable");
    assert_eq!(entries[0]["observation"]["checkpoint"]["revision"], 3);
    assert_eq!(entries[1]["status"], "rejected");
    assert_eq!(entries[1]["error"]["code"], "session_not_found");
    for arguments in [
        json!({"sessions":["saved"],"concurrency":0}),
        json!({"sessions":["saved"],"concurrency":33}),
        json!({"sessions":[""]}),
        json!({"sessions":["saved"],"principal":"mallory"}),
        json!({"sessions":vec!["saved";1001]}),
    ] {
        let rejected = wire.call("kirin_session_observe_many", arguments).await;
        assert_eq!(rejected["error"]["code"], -32602);
    }
    let empty = wire
        .call("kirin_session_observe_many", json!({"sessions":[]}))
        .await;
    assert_eq!(content(&empty)["sessions"], json!([]));
    let search = wire
        .call("kirin_session_search", json!({"text":"needle"}))
        .await;
    assert_eq!(content(&search)["hits"].as_array().unwrap().len(), 1);
    assert!(!search.to_string().contains("secret"));
    let messages = wire
        .call(
            "kirin_session_search_messages",
            json!({"session":"saved","text":"needle","limit":1}),
        )
        .await;
    assert_eq!(content(&messages)["hits"].as_array().unwrap().len(), 1);
    let message_cursor = content(&messages)["next_cursor"].clone();
    assert!(message_cursor.is_object());
    let next_messages = wire
        .call(
            "kirin_session_search_messages",
            json!({"session":"saved","text":"needle","limit":1,"cursor":message_cursor}),
        )
        .await;
    assert_eq!(content(&next_messages)["hits"].as_array().unwrap().len(), 1);
    assert_ne!(
        content(&messages)["hits"][0],
        content(&next_messages)["hits"][0]
    );
    assert!(content(&next_messages)["next_cursor"].is_null());
    let history = wire
        .call(
            "kirin_session_history",
            json!({"session":"saved","limit":1}),
        )
        .await;
    assert_eq!(content(&history)["cut"]["through_revision"], 3);
    let first: SessionHistoryPage = serde_json::from_value(content(&history).clone()).unwrap();
    assert_eq!(
        first.snapshots[0].checkpoint.messages,
        vec![
            Message::try_new(MessageData::User {
                text: "needle before compaction".into()
            })
            .expect("valid message")
        ]
    );
    assert_eq!(tree(&state), before);
    for (tool, args) in [
        (
            "kirin_session_observe",
            json!({"session":"saved","principal":"mallory"}),
        ),
        (
            "kirin_session_observe",
            json!({"session":"saved","revision":1}),
        ),
        (
            "kirin_session_get",
            json!({"session":"saved","principal":"mallory"}),
        ),
        (
            "kirin_session_get",
            json!({"session":"saved","state_dir":"/tmp"}),
        ),
        ("kirin_session_get", json!({"session":"saved","revision":0})),
        ("kirin_session_list", json!({"filters":{"tenant":"other"}})),
        ("kirin_session_list", json!({"limit":0})),
        ("kirin_session_list_live", json!({"limit":0})),
        ("kirin_session_list_live", json!({"live":"yes"})),
        (
            "kirin_session_list_live",
            json!({"filters":{"principal":"other"}}),
        ),
        ("kirin_session_list", json!({"limit":1001})),
        ("kirin_session_search", json!({"text":" "})),
        (
            "kirin_session_search_messages",
            json!({"session":"saved","text":"needle","kinds":["unknown"]}),
        ),
        (
            "kirin_session_history",
            json!({"session":"saved","from_revision":0}),
        ),
        (
            "kirin_session_history",
            json!({"session":"saved","limit":2,"cursor":first.next_cursor}),
        ),
        (
            "kirin_session_history",
            json!({"session":"private","limit":1,"cursor":first.next_cursor}),
        ),
        (
            "kirin_session_search_messages",
            json!({"session":"saved","text":"changed","limit":1,"cursor":message_cursor}),
        ),
    ] {
        assert_eq!(
            wire.call(tool, args).await["error"]["code"],
            -32602,
            "{tool}"
        );
    }
    assert_eq!(tree(&state), before);
    let missing = wire
        .call("kirin_session_get", json!({"session":"private"}))
        .await;
    assert_eq!(missing["result"]["isError"], true);
    assert_eq!(
        missing["result"]["structuredContent"]["code"],
        "session_not_found"
    );
    save(&store, &owned, 3, "later needle").await;
    let stale_messages = wire
        .call(
            "kirin_session_search_messages",
            json!({"session":"saved","text":"needle","limit":1,"cursor":message_cursor}),
        )
        .await;
    assert_eq!(stale_messages["result"]["isError"], true);
    assert_eq!(
        stale_messages["result"]["structuredContent"]["code"],
        "session_conflict"
    );
    let continued = wire
        .call(
            "kirin_session_history",
            json!({"session":"saved","limit":1,"cursor":first.next_cursor}),
        )
        .await;
    assert_eq!(content(&continued)["cut"], content(&history)["cut"]);
    assert_eq!(
        content(&continued)["snapshots"][0]["checkpoint"]["revision"],
        2
    );
    let cursor = content(&continued)["next_cursor"].clone();
    std::fs::write(store.revision_path(&owned.key().unwrap(), 3), b"broken").unwrap();
    let corrupt = wire
        .call(
            "kirin_session_history",
            json!({"session":"saved","limit":1,"cursor":cursor}),
        )
        .await;
    assert_eq!(corrupt["result"]["isError"], true);
    assert_eq!(
        corrupt["result"]["structuredContent"]["code"],
        "session_integrity"
    );
    assert!(
        corrupt["result"]["structuredContent"]
            .get("snapshots")
            .is_none()
    );
    assert!(!corrupt.to_string().contains(root.path().to_str().unwrap()));
    assert!(
        wire.request(3, "ping", json!({}))
            .await
            .get("result")
            .is_some()
    );
    wire.close().await;
}

#[tokio::test]
async fn configured_mcp_catalog_and_search_continue_with_host_filters() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let store = FileStore::try_new(&state).unwrap();
    for id in ["zeta", "alfa", "beta"] {
        save(&store, &scope("alice", "team", id), 0, "needle").await;
    }
    let foreign = scope("mallory", "team", "foreign");
    save(&store, &foreign, 0, "needle secret").await;
    let mut wire = Wire::try_new(&config(root.path(), &state)).await;
    let filters = json!({"session_ids":["alfa","zeta"],"cwds":[null]});
    let before = tree(&state);
    let first = wire
        .call(
            "kirin_session_list",
            json!({"filters":filters,"order":"session_id","limit":1}),
        )
        .await;
    let first = content(&first);
    assert_eq!(first["sessions"][0]["scope"]["session"], "alfa");
    let second = wire.call("kirin_session_list", json!({"filters":filters,"order":"session_id","limit":1,"after":first["next_after"],"after_created_at_ms":first["next_after_created_at_ms"]})).await;
    assert_eq!(content(&second)["sessions"][0]["scope"]["session"], "zeta");
    assert!(content(&second)["next_after"].is_null());
    let newest = wire.call("kirin_session_list", json!({"limit":1})).await;
    assert_eq!(content(&newest)["order"], "created_newest");
    let empty = wire
        .call("kirin_session_list", json!({"filters":{"session_ids":[]}}))
        .await;
    assert!(content(&empty)["sessions"].as_array().unwrap().is_empty());
    let first = wire
        .call(
            "kirin_session_search",
            json!({"filters":filters,"text":"needle","limit":1}),
        )
        .await;
    let first = content(&first);
    assert_eq!(first["hits"].as_array().unwrap().len(), 1);
    assert!(first["next_cursor"].is_object());
    assert_eq!(tree(&state), before);
    // Another principal's commit must not enter or invalidate this host's search.
    save(&store, &foreign, 1, "needle changed secret").await;
    let before = tree(&state);
    let second = wire
        .call(
            "kirin_session_search",
            json!({"filters":filters,"text":"needle","limit":1,"cursor":first["next_cursor"]}),
        )
        .await;
    let second = content(&second);
    assert_eq!(second["hits"].as_array().unwrap().len(), 1);
    assert!(second["next_cursor"].is_null());
    let mut hits = vec![
        first["hits"][0]["session"]["scope"]["session"]
            .as_str()
            .unwrap(),
        second["hits"][0]["session"]["scope"]["session"]
            .as_str()
            .unwrap(),
    ];
    hits.sort();
    assert_eq!(hits, ["alfa", "zeta"]);
    assert_eq!(tree(&state), before);
    wire.close().await;
}

#[tokio::test]
async fn configured_mcp_search_uses_an_explicit_external_prepared_cache() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let store = FileStore::try_new(&state).unwrap();
    save(&store, &scope("alice", "team", "saved"), 0, "red red").await;
    let path = config(root.path(), &state);
    let cache = root.path().join("search.sqlite");
    let mut body: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    body["session_search_cache"] = json!(cache);
    std::fs::write(&path, serde_json::to_vec(&body).unwrap()).unwrap();
    let before = tree(&state);
    let mut wire = Wire::try_new(&path).await;
    assert!(!cache.exists());
    for name in ["kirin_session_search", "kirin_session_search_live"] {
        let response = wire.call(name, json!({"text":"red","limit":10})).await;
        assert_eq!(
            content(&response)["hits"][0]["session"]["scope"]["session"],
            "saved"
        );
    }
    wire.close().await;
    assert!(cache.is_file());
    assert_eq!(tree(&state), before);
    let mut reopened = Wire::try_new(&path).await;
    let response = reopened
        .call(
            "kirin_session_search_messages",
            json!({"session":"saved","text":"red"}),
        )
        .await;
    assert_eq!(content(&response)["hits"].as_array().unwrap().len(), 1);
    reopened.close().await;
}
