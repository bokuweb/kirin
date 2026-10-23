//! Immutable topology ownership; each entry retains an independent supervisor.
use super::{
    McpConfiguration, McpStartup, McpTools, ReconnectPolicy, Server, connection::ConnectionSpec,
};
use kirin_core::{Error, Result, ToolPolicy};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

struct Entry {
    specification: ConnectionSpec,
    policy: ReconnectPolicy,
    startup: McpStartup,
    tools: Arc<McpTools>,
}
pub(super) struct Generation {
    entries: BTreeMap<String, Entry>,
    published: Mutex<Option<Arc<McpTools>>>,
}
impl Generation {
    pub(super) fn matches(&self, configuration: &McpConfiguration) -> bool {
        self.entries.len() == configuration.connections.len()
            && configuration
                .connections
                .iter()
                .all(|(spec, policy, startup)| {
                    self.entries.get(spec.name()).is_some_and(|entry| {
                        entry.specification == *spec
                            && entry.policy == *policy
                            && entry.startup == *startup
                    })
                })
    }
    pub(super) async fn prepare(
        configuration: McpConfiguration,
        previous: Option<&Self>,
        tracking: &super::quiescence::Quiescence,
    ) -> Result<Self> {
        let mut entries = BTreeMap::new();
        for (specification, policy, startup) in configuration.connections {
            let retained = previous
                .and_then(|generation| generation.entries.get(specification.name()))
                .filter(|entry| {
                    entry.specification == specification
                        && entry.policy == policy
                        && entry.startup == startup
                });
            let tools = if let Some(entry) = retained {
                entry.tools.clone()
            } else {
                Arc::new(
                    McpTools::connect_admitted(
                        McpConfiguration {
                            connections: vec![(specification.clone(), policy.clone(), startup)],
                        },
                        true,
                        Some(tracking),
                    )
                    .await?,
                )
            };
            entries.insert(
                specification.name().to_owned(),
                Entry {
                    specification,
                    policy,
                    startup,
                    tools,
                },
            );
        }
        Self::try_new(entries)
    }
    fn try_new(entries: BTreeMap<String, Entry>) -> Result<Self> {
        let generation = Self {
            entries,
            published: Mutex::new(None),
        };
        // Validate collisions and aggregate limits before this topology is published.
        generation.view()?;
        Ok(generation)
    }
    /// Copy current published definitions and exact endpoints, without owning or
    /// stopping the supervisors. The caller retains this generation across await.
    pub(super) fn view(&self) -> Result<Arc<McpTools>> {
        // Serialize snapshots so an older composition cannot replace a newer one.
        let mut published = self.published.lock().map_err(|_| Error::Integrity)?;
        match self.compose() {
            Ok(hub) => {
                let hub = Arc::new(hub);
                *published = Some(hub.clone());
                Ok(hub)
            }
            Err(Error::Invalid(message)) => published.clone().ok_or(Error::Invalid(message)),
            Err(error) => Err(error),
        }
    }
    fn compose(&self) -> Result<McpTools> {
        let mut hub = McpTools::default();
        let mut combined = super::discovery::State::default();
        for (index, (name, entry)) in self.entries.iter().enumerate() {
            let source = entry
                .tools
                .catalog
                .state
                .read()
                .map_err(|_| Error::Integrity)?;
            // Every entry was connected as a single-server hub.
            if let Some(server) = source.servers.get(&0) {
                combined.servers.insert(index, server.clone());
            }
            for (name, route) in &source.routes {
                let mut route = route.clone();
                route.connection = index;
                if combined.routes.insert(name.clone(), route).is_some() {
                    return Err(Error::Invalid("MCP tool name collision".into()));
                }
            }
            hub.servers.insert(
                name.clone(),
                Server {
                    connection: index,
                    policies: entry.specification.policies().clone(),
                },
            );
        }
        if combined
            .servers
            .values()
            .map(|server| server.instructions.as_str().len())
            .sum::<usize>()
            > 190_000
        {
            return Err(Error::Invalid(
                "MCP instructions or server count exceeds limit".into(),
            ));
        }
        combined.instructions()?;
        for route in combined.routes.values() {
            if let ToolPolicy::Mutation { verification, .. } = &route.spec.policy
                && !combined
                    .routes
                    .get(&verification.tool)
                    .is_some_and(|reader| reader.spec.policy.read_only() && !reader.spec.local)
            {
                return Err(Error::Invalid(
                    "verification must reference a hosted read tool".into(),
                ));
            }
        }
        *hub.catalog.state.write().map_err(|_| Error::Integrity)? = combined;
        Ok(hub)
    }
}
