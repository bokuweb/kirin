#![cfg(unix)]
use async_trait::async_trait;
use kirin_core::*;
use kirin_spill::{LocalSpillStore, SpillConfig};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;
fn scope(session: &str) -> Scope {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: session.into(),
    })
    .unwrap()
}
struct Inner {
    checked: AtomicUsize,
    changed: AtomicBool,
}
#[async_trait]
impl Toolbox for Inner {
    fn cache_epoch(&self) -> Result<u64> {
        Ok(42)
    }
    fn instructions(&self) -> Result<String> {
        Ok("literal guidance".into())
    }
    fn control_visible(&self, _: HarnessControl) -> bool {
        false
    }
    fn check_call(&self, call: &ToolCall) -> Result<()> {
        if call.id == "denied" {
            Err(Error::ToolDenied(ToolDenial::try_new("denied")?))
        } else {
            Ok(())
        }
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![ToolSpec::try_read(
            if self.changed.load(Ordering::SeqCst) {
                "spill_read"
            } else {
                "fetch"
            },
            json!({"type":"object"}),
        )?])
    }
    async fn execute_checked(
        &self,
        expected: &ToolSpec,
        call: &ToolCall,
        _: CancellationToken,
    ) -> Result<ToolResult> {
        self.checked.fetch_add(1, Ordering::SeqCst);
        if self.changed.load(Ordering::SeqCst) || expected.name != call.name {
            return Err(Error::ToolDefinitionChanged);
        }
        self.check_call(call)?;
        ToolResult::try_new(ToolResultData {
            value: Some(json!({"id":3})),
            meta: Some(json!({"keep":true})),
            model_text: Some("old projection".into()),
            ..ToolResult::text("日本語🦀".repeat(500)).into_data()
        })
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        panic!("must preserve checked routing")
    }
}
#[tokio::test]
async fn preserves_checked_routing_and_bound_metadata_and_reads_only_current_scope() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(LocalSpillStore::try_new(dir.path().join("spills")).unwrap());
    let config = SpillConfig::try_new(store.clone(), store, 640).unwrap();
    let inner = Arc::new(Inner {
        checked: AtomicUsize::new(0),
        changed: AtomicBool::new(false),
    });
    let tools = config.try_toolbox(scope("s"), inner.clone()).unwrap();
    assert_eq!(tools.cache_epoch().unwrap(), 42);
    assert!(!tools.control_visible(HarnessControl::UpdateTaskState));
    assert!(
        tools
            .instructions()
            .unwrap()
            .starts_with("literal guidance")
    );
    let catalog = tools.catalog().await.unwrap();
    let spec = catalog.iter().find(|s| s.name == "fetch").unwrap();
    let result = tools
        .execute_checked(
            spec,
            &ToolCall::try_call("c", "fetch", json!({})).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(inner.checked.load(Ordering::SeqCst), 1);
    assert!(result.text_content().len() <= 640);
    assert!(result.model_text.is_none());
    assert_eq!(result.value, Some(json!({"id":3})));
    assert_eq!(result.meta, Some(json!({"keep":true})));
    let text = result.text_content();
    let locator = text
        .split("Full formatted result stored at: ")
        .nth(1)
        .unwrap()
        .split(". Use spill_read")
        .next()
        .unwrap();
    let call =
        ToolCall::try_call("r", "spill_read", json!({"locator":locator,"limit":4096})).unwrap();
    let reader = catalog.iter().find(|s| s.name == "spill_read").unwrap();
    let page = tools
        .execute_checked(reader, &call, CancellationToken::new())
        .await
        .unwrap();
    let page: serde_json::Value = serde_json::from_str(&page.text_content()).unwrap();
    assert!(page["text"].as_str().unwrap().len() > 640); // Never spill reads again.
    assert_eq!(page["offset"], 0);
    assert!(page["next_offset"].as_u64().unwrap() > 0);
    let foreign = config.try_toolbox(scope("foreign"), inner.clone()).unwrap();
    assert!(
        foreign
            .execute_checked(reader, &call, CancellationToken::new())
            .await
            .is_err()
    );
    let malformed = ToolCall::try_call(
        "r",
        "spill_read",
        json!({"locator":locator,"principal":"p"}),
    )
    .unwrap();
    assert!(
        tools
            .execute(&malformed, CancellationToken::new())
            .await
            .is_err()
    );
    assert!(matches!(
        tools
            .execute_checked(
                spec,
                &ToolCall::try_call("denied", "fetch", json!({})).unwrap(),
                CancellationToken::new()
            )
            .await,
        Err(Error::ToolDenied(_))
    ));
    inner.changed.store(true, Ordering::SeqCst);
    assert!(matches!(
        tools
            .execute_checked(
                spec,
                &ToolCall::try_call("c", "fetch", json!({})).unwrap(),
                CancellationToken::new()
            )
            .await,
        Err(Error::ToolDefinitionChanged)
    ));
    assert!(tools.catalog().await.is_err());
    assert!(
        tools
            .execute_checked(reader, &call, CancellationToken::new())
            .await
            .is_err()
    );
}

struct InvalidReader {
    wrong_offset: bool,
}
#[async_trait]
impl kirin_spill::SpillReader for InvalidReader {
    async fn read_text(&self, request: &kirin_spill::SpillRead) -> Result<kirin_spill::SpillPage> {
        if self.wrong_offset {
            kirin_spill::SpillPage::try_new("x".into(), request.offset() + 1, 10)
        } else {
            kirin_spill::SpillPage::try_new("x".repeat(request.limit() + 1), request.offset(), 10)
        }
    }
}
#[tokio::test]
async fn rejects_reader_contract_violations_and_cancelled_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(LocalSpillStore::try_new(dir.path().join("spills")).unwrap());
    for wrong_offset in [true, false] {
        let config =
            SpillConfig::try_new(store.clone(), Arc::new(InvalidReader { wrong_offset }), 640)
                .unwrap();
        let inner = Arc::new(Inner {
            checked: AtomicUsize::new(0),
            changed: AtomicBool::new(false),
        });
        let tools = config.try_toolbox(scope("s"), inner.clone()).unwrap();
        let call =
            ToolCall::try_call("r", "spill_read", json!({"locator":"opaque", "limit":4})).unwrap();
        assert!(matches!(
            tools.execute(&call, CancellationToken::new()).await,
            Err(Error::Integrity)
        ));
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            tools.execute(&call, cancel).await,
            Err(Error::Cancelled)
        ));
        assert_eq!(inner.checked.load(Ordering::SeqCst), 0);
    }
}
