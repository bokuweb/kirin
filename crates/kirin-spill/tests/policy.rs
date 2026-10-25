use async_trait::async_trait;
use kirin_core::{
    Error, Result, Scope, ScopeData, ToolCall, ToolResult, ToolResultData, ToolSpec, Toolbox,
};
use kirin_runtime::{ScopedRuntime, ToolPostDecision, ToolPostNext, ToolPostPolicy};
use kirin_skills::SkillLayer;
use kirin_spill::{SpillPolicy, SpillRef, SpillRequest, SpillStore};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Memory {
    texts: Mutex<Vec<String>>,
    fail: bool,
}
#[async_trait]
impl SpillStore for Memory {
    async fn save_text(&self, request: &SpillRequest) -> Result<SpillRef> {
        if self.fail {
            return Err(Error::Adapter("PRIVATE_STORAGE_ERROR".into()));
        }
        self.texts.lock().unwrap().push(request.content().into());
        SpillRef::try_new(
            "artifact://saved".into(),
            request.content().len(),
            "Read this artifact.".into(),
        )
    }
}
fn scope() -> Scope {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "s".into(),
    })
    .unwrap()
}
struct Body(ToolResult, String);
#[async_trait]
impl Toolbox for Body {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![ToolSpec::try_read(&self.1, json!({"type":"object"}))?])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        Ok(self.0.clone())
    }
}
struct Decision(ToolPostDecision);
#[async_trait]
impl ToolPostPolicy for Decision {
    async fn decide(
        &self,
        _: &ToolCall,
        _: &ToolResult,
        _: CancellationToken,
        _: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        Ok(self.0.clone())
    }
}
async fn dispatch_observed(
    result: ToolResult,
    name: &str,
    store: Arc<dyn SpillStore>,
    cap: usize,
    decision: Option<ToolPostDecision>,
) -> (ToolResult, u64) {
    let policy = SpillPolicy::try_new(scope(), store, cap).unwrap();
    dispatch_policy(result, name, policy, decision).await
}
async fn dispatch_policy(
    result: ToolResult,
    name: &str,
    policy: SpillPolicy,
    decision: Option<ToolPostDecision>,
) -> (ToolResult, u64) {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(8).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
        .unwrap();
    let spec = ToolSpec::try_read(name, json!({"type":"object"})).unwrap();
    owner
        .register_tool(&registry, spec, Arc::new(Body(result, name.into())))
        .unwrap();
    let policy = Arc::new(policy);
    owner.after_tools(&registry, policy.clone()).unwrap();
    if let Some(decision) = decision {
        owner
            .after_tools(&registry, Arc::new(Decision(decision)))
            .unwrap();
    }
    let result = registry
        .view(&owner)
        .unwrap()
        .execute(
            &ToolCall::try_call("call", name, json!({})).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    (result, policy.failure_count())
}
async fn dispatch(
    result: ToolResult,
    name: &str,
    store: Arc<dyn SpillStore>,
    cap: usize,
    decision: Option<ToolPostDecision>,
) -> ToolResult {
    dispatch_observed(result, name, store, cap, decision)
        .await
        .0
}

struct Broken(&'static str);
#[async_trait]
impl SpillStore for Broken {
    async fn save_text(&self, request: &SpillRequest) -> Result<SpillRef> {
        match self.0 {
            "panic" => panic!("backend failed"),
            "bytes" => SpillRef::try_new("artifact://saved".into(), 0, "Read.".into()),
            "notice" => {
                SpillRef::try_new("a".repeat(1024), request.content().len(), "Read.".into())
            }
            _ => Err(Error::Adapter("backend failed".into())),
        }
    }
}
#[tokio::test]
async fn backend_failures_preserve_original_result_and_are_observable() {
    for mode in ["error", "bytes", "notice", "panic"] {
        let original = ToolResult::text("complete result".repeat(500));
        let (result, failures) =
            dispatch_observed(original.clone(), "fetch", Arc::new(Broken(mode)), 256, None).await;
        assert_eq!(result, original, "{mode}");
        assert_eq!(failures, 1, "{mode}");
    }
}
#[tokio::test]
async fn actual_registry_spills_full_ordered_text_preserving_canonical_fields() {
    let text = "日本語🦀\n".repeat(300);
    let store = Arc::new(Memory::default());
    let original = ToolResult::try_new(ToolResultData {
        content: vec![
            json!({"type":"text","text":&text}),
            json!({"type":"text","text":"last"}),
        ],
        structured_content: Some(json!({"original":true})),
        meta: Some(json!({"host":true})),
        concludes_turn: true,
        ..ToolResult::text("").into_data()
    })
    .unwrap();
    let result = dispatch(original.clone(), "fetch", store.clone(), 256, None).await;
    assert!(result.text_content().len() <= 256);
    assert!(result.text_content().contains("artifact://saved"));
    assert!(result.text_content().starts_with("日本語"));
    assert_eq!(*store.texts.lock().unwrap(), vec![format!("{text}last")]);
    assert_eq!(result.structured_content, original.structured_content);
    assert_eq!(result.meta, original.meta);
    assert!(result.concludes_turn);
}
#[tokio::test]
async fn safe_fallback_for_unsupported_content_readers_small_budgets_and_storage_failure() {
    let text = "x".repeat(3000);
    for (name, cap, content, fail) in [
        ("read", 256, vec![json!({"type":"text","text":text})], false),
        (
            "spill_read",
            256,
            vec![json!({"type":"text","text":text})],
            false,
        ),
        (
            "spill_search",
            256,
            vec![json!({"type":"text","text":text})],
            false,
        ),
        (
            "fetch",
            256,
            vec![
                json!({"type":"text","text":text}),
                json!({"type":"image","data":"opaque"}),
            ],
            false,
        ),
        ("fetch", 8, vec![json!({"type":"text","text":text})], false),
        ("fetch", 256, vec![json!({"type":"text","text":text})], true),
        (
            "fetch",
            4000,
            vec![json!({"type":"text","text":text})],
            false,
        ),
    ] {
        let original = ToolResult::try_new(ToolResultData {
            content,
            ..ToolResult::text("").into_data()
        })
        .unwrap();
        let store = Arc::new(Memory {
            fail,
            ..Memory::default()
        });
        let result = dispatch(original.clone(), name, store, cap, None).await;
        assert_eq!(result, original, "{name}/{cap}/{fail}");
    }
}
#[tokio::test]
async fn respects_later_post_decisions_and_spills_error_results() {
    let store = Arc::new(Memory::default());
    let original = ToolResult::text("original".repeat(500));
    let result = dispatch(
        original.clone(),
        "fetch",
        store.clone(),
        256,
        Some(ToolPostDecision::try_block(vec![json!({"type":"text","text":"denied"})]).unwrap()),
    )
    .await;
    assert!(result.is_error);
    assert_eq!(result.text_content(), "denied");
    assert!(store.texts.lock().unwrap().is_empty());
    let replacement = "reviewed".repeat(500);
    let result = dispatch(
        original,
        "fetch",
        store.clone(),
        256,
        Some(
            ToolPostDecision::try_accept(
                Some(vec![json!({"type":"text","text":replacement})]),
                None,
            )
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(*store.texts.lock().unwrap(), vec![replacement]);
    assert!(result.text_content().len() <= 256);
    let error = ToolResult::error("failure details".repeat(500));
    let result = dispatch(error, "fetch", store.clone(), 256, None).await;
    assert!(result.is_error);
    assert!(result.text_content().len() <= 256);
}
#[test]
fn rejects_invalid_policy_budgets() {
    for cap in [0, 1_048_577, usize::MAX] {
        assert!(SpillPolicy::try_new(scope(), Arc::new(Memory::default()), cap).is_err());
    }
}

#[tokio::test]
async fn token_policy_bounds_settled_content_and_preserves_failed_or_bypassed_results() {
    use kirin_spill::estimate_text_tokens;
    for cap in [0, 5, 26, 27, 32, 60, 150] {
        for name in ["fetch", "read", "spill_read", "spill_search"] {
            let store = Arc::new(Memory::default());
            let original = ToolResult::text("日本語🦀".repeat(500));
            let policy = SpillPolicy::try_new_tokens(scope(), store.clone(), cap).unwrap();
            let (result, failures) = dispatch_policy(original.clone(), name, policy, None).await;
            if name != "fetch" || failures > 0 {
                assert_eq!(result, original, "{name}/{cap}");
            } else {
                assert!(estimate_text_tokens(&result.text_content()) <= cap, "{cap}");
                assert_eq!(*store.texts.lock().unwrap(), vec![original.text_content()]);
                assert!(result.text_content().contains("artifact://saved"));
            }
            assert_eq!(
                failures,
                u64::from(name == "fetch" && cap < 27),
                "{name}/{cap}"
            );
        }
    }
    for mode in ["error", "bytes", "notice", "panic"] {
        let original = ToolResult::text("日本語🦀".repeat(500));
        let policy = SpillPolicy::try_new_tokens(scope(), Arc::new(Broken(mode)), 100).unwrap();
        let (result, failures) = dispatch_policy(original.clone(), "fetch", policy, None).await;
        assert_eq!(result, original, "{mode}");
        assert_eq!(failures, 1, "{mode}");
    }
    let store = Arc::new(Memory::default());
    let policy = SpillPolicy::try_new_tokens(scope(), store.clone(), 100).unwrap();
    let replacement = "reviewed 🦀".repeat(500);
    let decision =
        ToolPostDecision::try_accept(Some(vec![json!({"type":"text","text":replacement})]), None)
            .unwrap();
    let (result, failures) = dispatch_policy(
        ToolResult::error("original".repeat(500)),
        "fetch",
        policy,
        Some(decision),
    )
    .await;
    assert_eq!(failures, 0);
    assert_eq!(*store.texts.lock().unwrap(), vec![replacement]);
    assert!(result.is_error);
    assert!(estimate_text_tokens(&result.text_content()) <= 100);
}

#[tokio::test]
async fn token_policy_counts_block_framing_and_respects_value_replacement_and_blocks() {
    let store = Arc::new(Memory::default());
    // Many tiny blocks exceed 100 tokens even though their merged text does not.
    let original = ToolResult::try_new(ToolResultData {
        content: (0..30).map(|_| json!({"type":"text","text":"a"})).collect(),
        value: Some(json!({"canonical":true})),
        meta: Some(json!({"keep":true})),
        ..ToolResult::text("").into_data()
    })
    .unwrap();
    let policy = SpillPolicy::try_new_tokens(scope(), store.clone(), 100).unwrap();
    let (result, failures) = dispatch_policy(original.clone(), "fetch", policy, None).await;
    assert_eq!(failures, 0);
    assert_eq!(*store.texts.lock().unwrap(), vec!["a".repeat(30)]);
    assert_eq!(result.value, original.value);
    assert_eq!(result.meta, original.meta);
    assert!(result.text_content().contains("artifact://saved"));

    for decision in [
        ToolPostDecision::try_block(vec![json!({"type":"text","text":"blocked"})]).unwrap(),
        ToolPostDecision::try_accept(None, Some(json!({"replacement":true}))).unwrap(),
    ] {
        let store = Arc::new(Memory::default());
        let policy = SpillPolicy::try_new_tokens(scope(), store.clone(), 0).unwrap();
        let (_, failures) =
            dispatch_policy(original.clone(), "fetch", policy, Some(decision)).await;
        assert_eq!(failures, 0);
        assert!(store.texts.lock().unwrap().is_empty());
    }
    for original in [
        ToolResult::text("short"),
        ToolResult::try_new(ToolResultData {
            content: vec![json!({"type":"image","data":"opaque"})],
            ..ToolResult::text("").into_data()
        })
        .unwrap(),
    ] {
        let store = Arc::new(Memory::default());
        let policy = SpillPolicy::try_new_tokens(scope(), store.clone(), 100).unwrap();
        let (result, failures) = dispatch_policy(original.clone(), "fetch", policy, None).await;
        assert_eq!(result, original);
        assert_eq!(failures, 0);
        assert!(store.texts.lock().unwrap().is_empty());
    }
}
