use kirin_core::*;
use rmcp::model::{ClientRequest, ListToolsRequest, PaginatedRequestParams, ServerResult, Tool};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::RwLock,
    time::Duration,
};

#[derive(Default)]
pub(super) struct Catalog {
    pub(super) state: RwLock<State>,
    sync: tokio::sync::Mutex<()>,
    topology_member: bool,
}
#[derive(Clone)]
pub(super) struct PublishedServer {
    pub(super) name: String,
    pub(super) endpoint: super::lifecycle::Endpoint,
    pub(super) instructions: super::McpServerInstructions,
}
#[derive(Default)]
pub(super) struct State {
    pub(super) routes: BTreeMap<String, super::Route>,
    pub(super) servers: BTreeMap<usize, PublishedServer>,
    generations: BTreeMap<usize, u64>,
}
impl State {
    pub(super) fn instructions(&self) -> Result<String> {
        let sections = self
            .servers
            .values()
            .filter(|server| !server.instructions.as_str().is_empty())
            .map(|server| (server.name.clone(), server.instructions.as_str().to_owned()))
            .collect();
        let names = self.servers.values().map(|server| server.name.as_str());
        super::instructions_for(names, &sections)
    }
}
impl Catalog {
    pub(super) fn topology_member() -> Self {
        Self {
            topology_member: true,
            ..Self::default()
        }
    }

    pub(super) async fn synchronize(
        &self,
        prefix: &str,
        connection: usize,
        endpoint: &super::lifecycle::Endpoint,
        policies: &BTreeMap<String, ToolPolicy>,
        initial: bool,
    ) -> Result<()> {
        // Notification, explicit refresh and initial discovery share one queue.
        let _sync = self.sync.lock().await;
        if self
            .state
            .read()
            .map_err(|_| Error::Integrity)?
            .generations
            .get(&connection)
            .is_some_and(|generation| *generation > endpoint.generation)
        {
            return Err(Error::Cancelled);
        }
        let peer = &endpoint.peer;
        let info = peer.peer_info();
        let raw = info
            .as_ref()
            .and_then(|info| info.instructions.as_deref())
            .unwrap_or_default();
        // Match ECMAScript trimEnd: NEL is literal content, while BOM is
        // trailing whitespace. Rust's Unicode whitespace predicate differs.
        let text = raw.trim_end_matches(|c| {
            matches!(c,
                '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' |
                '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' |
                '\u{205f}' | '\u{3000}' | '\u{feff}'
            )
        });
        let instructions = super::McpServerInstructions::try_new(if text.is_empty() {
            String::new()
        } else {
            format!("### MCP server: {prefix}\n\n{text}")
        })?;
        let advertised = if policies.is_empty() {
            Vec::new()
        } else {
            tokio::time::timeout(Duration::from_secs(10), tools(endpoint))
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
                        endpoint: endpoint.clone(),
                    },
                )
                .is_some()
            {
                return Err(Error::Invalid("MCP tool name collision".into()));
            }
        }
        let mut current = self.state.write().map_err(|_| Error::Integrity)?;
        let mut proposed = current.routes.clone();
        proposed.retain(|_, route| route.connection != connection);
        for (name, route) in next {
            if proposed.insert(name, route).is_some() {
                return Err(Error::Invalid("MCP tool name collision".into()));
            }
        }
        // Retain exactly the canonical definitions published to model callers.
        // Otherwise normalization (for example required: []) looks like a change.
        let definitions = proposed.values().map(|route| route.spec.clone());
        let canonical = if self.topology_member {
            // The owning generation checks references across all server members.
            definitions
                .map(canonical_tool_definition)
                .collect::<Result<Vec<_>>>()?
        } else {
            canonical_catalog(definitions.collect())?
        };
        for spec in canonical {
            let route = proposed.get_mut(&spec.name).ok_or(Error::Integrity)?;
            route.spec = spec;
        }
        let mut servers = current.servers.clone();
        servers.insert(
            connection,
            PublishedServer {
                name: prefix.into(),
                endpoint: endpoint.clone(),
                instructions,
            },
        );
        if servers.len() > 128
            || servers
                .values()
                .map(|server| server.instructions.as_str().len())
                .sum::<usize>()
                > 190_000
        {
            return Err(Error::Invalid(
                "MCP instructions or server count exceeds limit".into(),
            ));
        }
        let next = State {
            routes: proposed,
            servers,
            generations: current.generations.clone(),
        };
        next.instructions()?;
        *current = next;
        current.generations.insert(connection, endpoint.generation);
        Ok(())
    }
    pub(super) async fn withdraw(&self, connection: usize) -> Result<()> {
        let _sync = self.sync.lock().await;
        let mut current = self.state.write().map_err(|_| Error::Integrity)?;
        current
            .routes
            .retain(|_, route| route.connection != connection);
        current.servers.remove(&connection);
        // Tombstone prevents a queued obsolete generation from reappearing.
        current.generations.insert(connection, u64::MAX);
        Ok(())
    }
    pub(super) fn endpoint(&self, connection: usize) -> Result<super::lifecycle::Endpoint> {
        self.state
            .read()
            .map_err(|_| Error::Integrity)?
            .servers
            .get(&connection)
            .map(|server| server.endpoint.clone())
            .ok_or_else(|| Error::Adapter("MCP server unavailable".into()))
    }
}

/// Fetch a complete, fresh generation before allowing any of it to become visible.
pub(super) async fn tools(endpoint: &super::lifecycle::Endpoint) -> Result<Vec<Tool>> {
    let peer = &endpoint.peer;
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
            endpoint,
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
