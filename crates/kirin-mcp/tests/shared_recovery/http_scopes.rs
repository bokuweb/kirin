//! Observe live HTTP guidance through the public host-bound scope registry.
use super::super::scoped_snapshot;
use kirin_core::{Result, Toolbox};
use kirin_mcp::{
    McpResourceRegistration, McpResourceScope, McpTools, ScopedMcpResourceView, ScopedMcpResources,
};
use std::sync::Arc;

pub(super) struct HttpScopes {
    registry: ScopedMcpResources,
    views: [ScopedMcpResourceView; 4],
    _registration: McpResourceRegistration,
}
impl HttpScopes {
    pub(super) fn try_new(hub: Arc<McpTools>) -> Result<Self> {
        let registry = ScopedMcpResources::try_new(1)?;
        let scope =
            |path: &[&str]| McpResourceScope::try_new(path.iter().map(|s| (*s).into()).collect());
        let views = [
            registry.view(scope(&["session"])?)?,
            registry.view(scope(&["session", "nested"])?)?,
            registry.view(scope(&[])?)?,
            registry.view(scope(&["sibling"])?)?,
        ];
        let registration = registry.register(scope(&["session"])?, "server", hub)?;
        Ok(Self {
            registry,
            views,
            _registration: registration,
        })
    }

    pub(super) async fn check(&self, generation: Option<usize>) {
        for view in &self.views[..2] {
            scoped_snapshot(view, generation);
            let mut names: Vec<_> = view
                .catalog()
                .await
                .unwrap()
                .into_iter()
                .map(|tool| tool.name.clone())
                .collect();
            names.sort();
            assert_eq!(
                names,
                [
                    "list_mcp_resource_templates",
                    "list_mcp_resources",
                    "read_mcp_resource"
                ]
            );
        }
        for view in &self.views[2..] {
            assert!(view.instructions().unwrap().is_empty());
            assert!(view.catalog().await.unwrap().is_empty());
        }
    }

    pub(super) async fn close(&self) {
        // Release the scope's owning Arc before McpTools::close consumes it.
        // Retained views must lose both the server name and its body.
        self.registry.close().unwrap();
        for view in &self.views {
            assert!(view.instructions().unwrap().is_empty());
            assert!(view.catalog().await.unwrap().is_empty());
        }
    }
}
