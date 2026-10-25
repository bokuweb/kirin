use super::McpTools;
use kirin_core::*;
use rmcp::{
    Peer, RoleClient,
    model::{
        CancelledNotificationParam, ClientRequest, ListResourceTemplatesRequest,
        ListResourcesRequest, PaginatedRequestParams, ReadResourceRequest,
        ReadResourceRequestParams, RequestId, ServerResult,
    },
    service::PeerRequestOptions,
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};
use tokio_util::sync::CancellationToken;

const LIST: &str = "list_mcp_resources";
const TEMPLATES: &str = "list_mcp_resource_templates";
const READ: &str = "read_mcp_resource";
const RESULT_LIMIT: usize = 2_000_000;
const ITEM_LIMIT: usize = 2048;
const PAGE_LIMIT: usize = 64;

pub(super) fn checked_call(call: &ToolCall) -> Result<&str> {
    let spec = catalog()?
        .into_iter()
        .find(|spec| spec.name == call.name)
        .ok_or_else(|| Error::Invalid("MCP resource operation".into()))?;
    validate_arguments(&spec, &call.arguments)?;
    for field in ["uri", "cursor"] {
        if call
            .arguments
            .get(field)
            .and_then(Value::as_str)
            .is_some_and(|s| s.len() > 8192)
        {
            return Err(Error::Invalid("MCP resource argument too large".into()));
        }
    }
    call.arguments["server"]
        .as_str()
        .ok_or_else(|| Error::Invalid("MCP resource server".into()))
}

pub(super) fn project_result(server: &str, data: Value) -> Result<ToolResult> {
    if serde_json::to_vec(&data)?.len() > RESULT_LIMIT {
        return Err(Error::Adapter("MCP resource result too large".into()));
    }
    let mut projection = data.clone();
    hide_binary(&mut projection);
    let model_text = format!(
        "MCP server: {server}\n{}",
        serde_json::to_string(&projection)?
    );
    ToolResult::try_new(ToolResultData {
        content: vec![json!({"type":"text","text":model_text})],
        structured_content: None,
        value: Some(data),
        meta: None,
        model_text: Some(model_text),
        additional_contexts: vec![],
        concludes_turn: false,
        is_error: false,
    })
}

pub(super) fn is_resource_tool(name: &str) -> bool {
    matches!(name, LIST | TEMPLATES | READ)
}
pub(super) fn catalog() -> Result<Vec<ToolSpec>> {
    [LIST, TEMPLATES, READ].into_iter().map(|name| {
        let mut properties = json!({"server":{"type":"string","minLength":1,"maxLength":256}});
        let mut required = vec!["server"];
        if name == READ {
            properties["uri"] = json!({"type":"string","minLength":1,"maxLength":8192});
            required.push("uri");
        } else {
            properties["cursor"] = json!({"type":"string","maxLength":8192});
        }
        ToolSpec::try_new(ToolSpecData {
            name: name.into(),
            description: if name == READ { "Read an explicit URI from a configured MCP server." } else { "List configured MCP server resources or URI templates. Omit cursor to collect all pages; pass nextCursor unchanged for one page." }.into(),
            input_schema: json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
            output_schema: None,
            policy: ToolPolicy::ReadOnly { poll: true },
            local: false,
        })
    }).collect()
}

impl McpTools {
    pub(super) async fn execute_resource(
        &self,
        call: &ToolCall,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        let server = checked_call(call)?;
        let index = self
            .servers
            .get(server)
            .ok_or_else(|| Error::Invalid("MCP resource server unavailable".into()))?;
        let endpoint = self.catalog.endpoint(index.connection)?;
        let future = self.resource_result(&endpoint, call);
        let data = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            result = tokio::time::timeout(endpoint.timeout.duration(), future) => result.map_err(|_| Error::Transient)??,
        };
        project_result(server, data)
    }

    async fn resource_result(
        &self,
        endpoint: &super::lifecycle::Endpoint,
        call: &ToolCall,
    ) -> Result<Value> {
        let mut cursor = call
            .arguments
            .get("cursor")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let single_page = cursor.is_some();
        let mut seen = BTreeSet::new();
        let mut collected = Vec::new();
        let mut aggregate = None;
        let key = if call.name == LIST {
            "resources"
        } else {
            "resourceTemplates"
        };
        for _ in 0..PAGE_LIMIT {
            if let Some(value) = &cursor
                && (value.len() > 8192 || !seen.insert(value.clone()))
            {
                return Err(Error::Adapter(
                    "MCP pagination cursor repeats or exceeds limit".into(),
                ));
            }
            let params = PaginatedRequestParams::default().with_cursor(cursor.clone());
            let request = match call.name.as_str() {
                READ => ClientRequest::ReadResourceRequest(ReadResourceRequest::new(
                    ReadResourceRequestParams::new(
                        call.arguments["uri"]
                            .as_str()
                            .ok_or_else(|| Error::Invalid("MCP resource URI".into()))?,
                    ),
                )),
                LIST => {
                    ClientRequest::ListResourcesRequest(ListResourcesRequest::with_param(params))
                }
                _ => ClientRequest::ListResourceTemplatesRequest(
                    ListResourceTemplatesRequest::with_param(params),
                ),
            };
            // Bypass SDK response caches: an upstream failure must remain a failure,
            // and successive verification reads must observe fresh server state.
            let result = fresh_request(endpoint, request).await?;
            let data = match result {
                ServerResult::ReadResourceResult(value) if call.name == READ => {
                    serde_json::to_value(value)?
                }
                ServerResult::ListResourcesResult(value) if call.name == LIST => {
                    serde_json::to_value(value)?
                }
                ServerResult::ListResourceTemplatesResult(value) if call.name == TEMPLATES => {
                    serde_json::to_value(value)?
                }
                _ => return Err(Error::Adapter("unexpected MCP resource response".into())),
            };
            if serde_json::to_vec(&data)?.len() > RESULT_LIMIT {
                return Err(Error::Adapter("MCP resource result too large".into()));
            }
            if call.name == READ {
                return Ok(data);
            }
            let items = data[key]
                .as_array()
                .ok_or_else(|| Error::Adapter("MCP resource list".into()))?;
            if collected.len() + items.len() > ITEM_LIMIT {
                return Err(Error::Adapter("MCP resource item limit".into()));
            }
            if single_page {
                return Ok(data);
            }
            collected.extend(items.iter().cloned());
            cursor = data
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            // The aggregate belongs to the first page, including its metadata.
            // Later pages contribute items and a cursor, never replacement metadata.
            let data = aggregate.get_or_insert(data);
            data[key] = json!(collected);
            match &cursor {
                Some(cursor) => data["nextCursor"] = json!(cursor),
                None => {
                    data.as_object_mut()
                        .ok_or(Error::Integrity)?
                        .remove("nextCursor");
                }
            }
            if serde_json::to_vec(&data)?.len() > RESULT_LIMIT {
                return Err(Error::Adapter("MCP resource result too large".into()));
            }
            if cursor.is_none() {
                return aggregate.ok_or(Error::Integrity);
            }
        }
        Err(Error::Adapter("MCP resource page limit".into()))
    }
}

struct RequestGuard {
    peer: Peer<RoleClient>,
    id: Option<RequestId>,
}
impl Drop for RequestGuard {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let peer = self.peer.clone();
            tokio::spawn(async move {
                let _ = tokio::time::timeout(
                    Duration::from_secs(1),
                    peer.notify_cancelled(CancelledNotificationParam::new(
                        Some(id),
                        Some("MCP request cancelled".into()),
                    )),
                )
                .await;
            });
        }
    }
}
pub(super) async fn fresh_request(
    endpoint: &super::lifecycle::Endpoint,
    request: ClientRequest,
) -> Result<ServerResult> {
    endpoint.ensure_available()?;
    let peer = &endpoint.peer;
    let handle = peer
        .send_request_with_option(request, PeerRequestOptions::no_options())
        .await
        .map_err(|error| endpoint.error(error))?;
    let mut guard = RequestGuard {
        peer: peer.clone(),
        id: Some(handle.id.clone()),
    };
    let result = handle.await_response().await;
    guard.id.take();
    result.map_err(|error| endpoint.error(error))
}

fn hide_binary(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(hide_binary),
        Value::Object(fields) => {
            for (key, value) in fields {
                if key == "blob"
                    && let Some(blob) = value.as_str()
                {
                    // Match the reference JSON replacer's JavaScript string length,
                    // including arbitrary Unicode metadata named `blob`.
                    *value = json!(format!(
                        "[binary resource: {} base64 characters; available to programmatic callers]",
                        blob.encode_utf16().count()
                    ));
                } else {
                    hide_binary(value);
                }
            }
        }
        _ => {}
    }
}
