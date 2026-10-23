use async_trait::async_trait;
use kirin_core::{Error, Result, Toolbox};
use kirin_mcp::{
    McpResourceProvider, McpResourceRequest, McpResourceScope, McpServerInstructions,
    ScopedMcpResources,
};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

struct Provider {
    text: Mutex<String>,
    fail: bool,
    reenter: Option<ScopedMcpResources>,
}
#[async_trait]
impl McpResourceProvider for Provider {
    fn server_instructions(&self, _: &str) -> Result<McpServerInstructions> {
        if let Some(registry) = &self.reenter {
            // A write operation proves callbacks run outside publication locks.
            let registration = registry.register(scope(&["callback"]), "probe", provider(""))?;
            registration.dispose()?;
        }
        if self.fail {
            return Err(Error::Adapter("instructions unavailable".into()));
        }
        McpServerInstructions::try_new(self.text.lock().unwrap().clone())
    }
    async fn request(&self, _: &McpResourceRequest, _: CancellationToken) -> Result<Value> {
        panic!("instruction assembly must not perform resource I/O")
    }
}
fn scope(path: &[&str]) -> McpResourceScope {
    McpResourceScope::try_new(path.iter().map(|s| (*s).into()).collect()).unwrap()
}
fn provider(text: &str) -> Arc<Provider> {
    Arc::new(Provider {
        text: Mutex::new(text.into()),
        fail: false,
        reenter: None,
    })
}

#[test]
fn instruction_instances_are_admitted_by_utf8_bytes() {
    assert!(
        McpServerInstructions::try_new("")
            .unwrap()
            .as_str()
            .is_empty()
    );
    let exact = format!("{}aa", "語".repeat(10_922));
    assert_eq!(exact.len(), 32_768);
    assert_eq!(
        McpServerInstructions::try_new(exact.clone())
            .unwrap()
            .as_str(),
        exact
    );
    assert!(matches!(
        McpServerInstructions::try_new(format!("{exact}a")),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn literal_live_bodies_shadow_restore_and_propagate_errors_without_fallback() {
    let registry = ScopedMcpResources::try_new(4).unwrap();
    let root = registry.view(scope(&[])).unwrap();
    let child = registry.view(scope(&["a", "child"])).unwrap();
    let global = provider("ancestor ${value} {{secret}}");
    let _global = registry
        .register(scope(&[]), "docs", global.clone())
        .unwrap();
    let local = provider("");
    let registration = registry
        .register(scope(&["a"]), "docs", local.clone())
        .unwrap();
    assert!(
        root.instructions()
            .unwrap()
            .contains("ancestor ${value} {{secret}}")
    );
    assert!(!child.instructions().unwrap().contains("ancestor"));
    *local.text.lock().unwrap() = "local ${value} {{secret}}".into();
    assert!(
        child
            .instructions()
            .unwrap()
            .ends_with("local ${value} {{secret}}")
    );
    registration.dispose().unwrap();
    assert!(
        child
            .instructions()
            .unwrap()
            .contains("ancestor ${value} {{secret}}")
    );
    let failed = Arc::new(Provider {
        text: Mutex::new(String::new()),
        fail: true,
        reenter: None,
    });
    let _failed = registry.register(scope(&["a"]), "docs", failed).unwrap();
    assert!(matches!(child.instructions(), Err(Error::Adapter(_))));
    assert!(root.instructions().is_ok());
    registry.close().unwrap();
    assert!(child.instructions().unwrap().is_empty());
}

#[test]
fn callbacks_can_reenter_registry_and_aggregate_bodies_remain_bounded() {
    let registry = ScopedMcpResources::try_new(8).unwrap();
    let reentrant = Arc::new(Provider {
        text: Mutex::new("reentrant".into()),
        fail: false,
        reenter: Some(registry.clone()),
    });
    let handle = registry.register(scope(&[]), "docs", reentrant).unwrap();
    let view = registry.view(scope(&[])).unwrap();
    assert!(view.instructions().unwrap().ends_with("reentrant"));
    handle.dispose().unwrap();
    let mut handles = vec![];
    for index in 0..6 {
        handles.push(
            registry
                .register(
                    scope(&[]),
                    format!("server{index}"),
                    provider(&"x".repeat(32_768)),
                )
                .unwrap(),
        );
    }
    assert!(matches!(view.instructions(), Err(Error::Invalid(_))));
    drop(handles.pop());
    assert!(view.instructions().unwrap().len() < 200_000);
    registry.close().unwrap();
}
