use async_trait::async_trait;
use kirin_core::*;
use kirin_store::MemoryStore;
use proptest::prelude::*;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

fn context() -> ToolContext {
    ToolContext::try_new(ToolContextData {
        id: "host-context".into(),
        content: vec![json!({"type":"text", "text":"host-only".repeat(2048)})],
        source: json!({"kind":"test"}),
    })
    .unwrap()
}

fn result(text: String, flags: u8) -> ToolResult {
    let is_error = flags & 1 != 0;
    ToolResult::try_new(ToolResultData {
        content: vec![json!({"type":"text", "text":text})],
        structured_content: (flags & 2 != 0).then(|| json!({"n":42})),
        value: (flags & 2 == 0 && !is_error && flags & 4 != 0).then_some(serde_json::Value::Null),
        meta: (flags & 8 != 0).then(|| json!({"tag":"文\n😀"})),
        model_text: (flags & 16 != 0).then(|| "concise\n文😀".into()),
        additional_contexts: if flags & 32 != 0 {
            vec![context()]
        } else {
            vec![]
        },
        concludes_turn: !is_error && flags & 64 != 0,
        is_error,
    })
    .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn model_projection_matches_the_complete_checked_wire_contract(
        text in prop::collection::vec(any::<char>(), 0..128), flags in any::<u8>(),
    ) {
        let result = result(text.into_iter().collect(), flags);
        let before = serde_json::to_vec(&result).unwrap();
        let identity = result.identity();
        let expected = match &result.model_text {
            Some(text) => text.clone(),
            None => {
                let mut data = result.to_data();
                data.additional_contexts.clear();
                data.concludes_turn = false;
                serde_json::to_string(&data).unwrap()
            }
        };
        prop_assert_eq!(result.model_content().unwrap(), expected);
        prop_assert_eq!(serde_json::to_vec(&result).unwrap(), before);
        prop_assert_eq!(result.identity(), identity);
    }
}

#[test]
fn large_model_projection_preserves_the_original_result() {
    let result = ToolResult::text("x".repeat(32 * 1024 * 1024));
    let projection = result.model_content().unwrap();
    assert_eq!(
        projection.len(),
        result.content[0]["text"].as_str().unwrap().len() + 55
    );
    assert_eq!(
        result.content[0]["text"].as_str().unwrap().len(),
        32 * 1024 * 1024
    );
}

struct Tools(ToolResult);
#[async_trait]
impl Toolbox for Tools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![ToolSpec::try_read("read", json!({"type":"object"}))?])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        Ok(self.0.clone())
    }
}
struct Script(AtomicUsize);
#[async_trait]
impl Model for Script {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        ModelResponse::try_new(if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            ModelResponseData {
                calls: vec![ToolCall::try_call("call", "read", json!({}))?],
                ..Default::default()
            }
        } else {
            ModelResponseData {
                text: "done".into(),
                ..Default::default()
            }
        })
    }
}

#[tokio::test]
async fn engine_presentation_budget_counts_all_fields_and_retains_contexts() {
    let limit = 8192;
    for bytes in [limit - 1, limit, limit + 1] {
        for unit in ["a", "\n", "\u{0000}", "文", "😀"] {
            for flags in [32, 32 | 1 | 2 | 8 | 16, 32 | 4 | 8 | 64] {
                let mut data = result(String::new(), flags).into_data();
                let contexts = std::mem::take(&mut data.additional_contexts);
                let overhead = serde_json::to_vec(&data).unwrap().len();
                let text_bytes = bytes - overhead;
                let unit_bytes = serde_json::to_vec(unit).unwrap().len() - 2;
                data.content[0]["text"] = json!(format!(
                    "{}{}",
                    unit.repeat(text_bytes / unit_bytes),
                    "a".repeat(text_bytes % unit_bytes)
                ));
                assert_eq!(serde_json::to_vec(&data).unwrap().len(), bytes);
                data.additional_contexts = contexts.clone();
                let original = ToolResult::try_new(data).unwrap();
                let identity = original.identity();
                let tools = Tools(original.clone());
                let store = MemoryStore::default();
                let model = Script(AtomicUsize::new(0));
                let scope = Scope::try_new(ScopeData {
                    principal: "p".into(),
                    tenant: "t".into(),
                    session: "s".into(),
                })
                .unwrap();
                Engine::try_new(EngineOptions {
                    model: &model,
                    tools: &tools,
                    store: &store,
                    skills: None,
                    events: &NoEvents,
                    system: "system".into(),
                    budget: Budget::try_new(BudgetData {
                        tool_result_chars: limit,
                        ..Default::default()
                    })
                    .unwrap(),
                })
                .unwrap()
                .run(
                    RunInput::try_prompt(scope.clone(), "read").unwrap(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
                let cp = store.load(&scope.key().unwrap()).await.unwrap().unwrap();
                let output = cp
                    .messages
                    .iter()
                    .find_map(|m| match m.as_ref() {
                        MessageData::Tool { result, .. } => Some(result),
                        _ => None,
                    })
                    .unwrap();
                assert_eq!(output.additional_contexts, contexts);
                if bytes <= limit {
                    assert_eq!(
                        output, &original,
                        "bytes={bytes}, unit={unit:?}, flags={flags}"
                    );
                    assert_eq!(output.identity(), identity);
                } else {
                    assert!(output.is_error);
                    assert!(!output.concludes_turn);
                    assert!(output.text_content().starts_with("TOOL_OUTPUT_TOO_LARGE"));
                }
                assert_eq!(
                    cp.messages
                        .iter()
                        .filter(|m| matches!(m.as_ref(), MessageData::ToolContext { .. }))
                        .count(),
                    1
                );
            }
        }
    }
}
