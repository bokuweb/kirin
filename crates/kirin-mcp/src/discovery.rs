use kirin_core::*;
use rmcp::{
    Peer, RoleClient,
    model::{ClientRequest, ListToolsRequest, PaginatedRequestParams, ServerResult, Tool},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::RwLock,
    time::Duration,
};

#[derive(Default)]
pub(super) struct Catalog {
    pub(super) routes: RwLock<BTreeMap<String, super::Route>>,
    sync: tokio::sync::Mutex<()>,
}
impl Catalog {
    pub(super) async fn synchronize(
        &self,
        prefix: &str,
        connection: usize,
        peer: &Peer<RoleClient>,
        policies: &BTreeMap<String, ToolPolicy>,
        initial: bool,
    ) -> Result<()> {
        // Notification, explicit refresh and initial discovery share one queue.
        let _sync = self.sync.lock().await;
        let advertised = if policies.is_empty() {
            Vec::new()
        } else {
            tokio::time::timeout(Duration::from_secs(10), tools(peer))
                .await
                .map_err(|_| Error::Transient)??
        };
        let capable = peer
            .peer_info()
            .is_some_and(|info| info.capabilities.tools.is_some());
        let mut next = BTreeMap::new();
        for (remote, policy) in policies {
            let Some(tool) = advertised.iter().find(|tool| tool.name == remote.as_str()) else {
                if initial && capable {
                    return Err(Error::Invalid(format!(
                        "configured MCP tool missing: {prefix}__{remote}"
                    )));
                }
                continue;
            };
            let identity = super::McpToolIdentity::try_new(prefix, remote)?;
            let name = identity.public_name().to_owned();
            let spec = ToolSpec::try_new(ToolSpecData {
                name: name.clone(),
                description: tool.description.as_deref().unwrap_or_default().into(),
                input_schema: serde_json::to_value(&tool.input_schema)?,
                output_schema: tool
                    .output_schema
                    .as_ref()
                    .map(serde_json::to_value)
                    .transpose()?,
                policy: policy.clone(),
                local: false,
            })?;
            if next
                .insert(
                    name,
                    super::Route {
                        connection,
                        identity,
                        spec,
                    },
                )
                .is_some()
            {
                return Err(Error::Invalid("MCP tool name collision".into()));
            }
        }
        let mut current = self.routes.write().map_err(|_| Error::Integrity)?;
        let mut proposed = current.clone();
        proposed.retain(|_, route| route.connection != connection);
        for (name, route) in next {
            if proposed.insert(name, route).is_some() {
                return Err(Error::Invalid("MCP tool name collision".into()));
            }
        }
        // Retain exactly the canonical definitions published to model callers.
        // Otherwise normalization (for example required: []) looks like a change.
        let canonical =
            canonical_catalog(proposed.values().map(|route| route.spec.clone()).collect())?;
        for spec in canonical {
            let route = proposed.get_mut(&spec.name).ok_or(Error::Integrity)?;
            route.spec = spec;
        }
        *current = proposed;
        Ok(())
    }
}

/// Fetch a complete, fresh generation before allowing any of it to become visible.
pub(super) async fn tools(peer: &Peer<RoleClient>) -> Result<Vec<Tool>> {
    if peer
        .peer_info()
        .is_none_or(|info| info.capabilities.tools.is_none())
    {
        return Ok(Vec::new());
    }
    let mut cursor: Option<String> = None;
    let mut cursors = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut tools = Vec::new();
    let mut bytes = 0usize;
    for _ in 0..64 {
        if let Some(value) = &cursor
            && (value.len() > 8192 || !cursors.insert(value.clone()))
        {
            return Err(Error::Adapter(
                "MCP tool cursor repeats or exceeds limit".into(),
            ));
        }
        let params = PaginatedRequestParams::default().with_cursor(cursor);
        let result = super::resources::fresh_request(
            peer,
            ClientRequest::ListToolsRequest(ListToolsRequest::with_param(params)),
        )
        .await?;
        let ServerResult::ListToolsResult(page) = result else {
            return Err(Error::Adapter("unexpected MCP tool list response".into()));
        };
        bytes = bytes
            .checked_add(serde_json::to_vec(&page)?.len())
            .ok_or(Error::Integrity)?;
        if tools.len() + page.tools.len() > 2048 || bytes > 2_000_000 {
            return Err(Error::Adapter("MCP tool catalog exceeds limit".into()));
        }
        for tool in page.tools {
            if !names.insert(tool.name.clone()) {
                return Err(Error::Adapter("duplicate MCP tool name".into()));
            }
            tools.push(tool);
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            return Ok(tools);
        }
    }
    Err(Error::Adapter("MCP tool page limit".into()))
}
