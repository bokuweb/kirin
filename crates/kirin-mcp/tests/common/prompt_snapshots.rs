//! Byte-exact MCP contributions rendered by the hash-pinned actual SystemPrompt.
use kirin_core::Toolbox;
use kirin_mcp::ScopedMcpResourceView;
use serde_json::Value;
use std::sync::LazyLock;

static SNAPSHOTS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../fixtures/deepseek_mcp_prompt_snapshots.json"
    ))
    .unwrap()
});

pub fn check(history: &str, step: &str, views: &[ScopedMcpResourceView]) {
    let indices = SNAPSHOTS["histories"][history][step].as_array().unwrap();
    assert_eq!(indices.len(), views.len());
    for (scope, (view, index)) in views.iter().zip(indices).enumerate() {
        let expected = SNAPSHOTS["prompts"][index.as_u64().unwrap() as usize]
            .as_str()
            .unwrap();
        assert_eq!(
            view.instructions().unwrap(),
            expected,
            "{history}, step {step}, scope {scope}: actual reference MCP rendering"
        );
    }
}
