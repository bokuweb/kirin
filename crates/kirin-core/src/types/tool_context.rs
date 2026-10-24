//! Producer-authored user context, retained independently of tool presentation.
use super::tool_result::{bounded_tool_encoded, bounded_tool_json};
use super::{Error, Result, Validate, invalid_if};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A user-role message from a merge-extensible host producer. The role is fixed
/// by `Message::ToolContext`; a producer cannot smuggle an assistant/system role.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolContextData {
    pub id: String,
    pub content: Vec<Value>,
    pub source: Value,
}
validated_type!(ToolContext, ToolContextData);

fn label(value: &Value, key: &str) -> bool {
    value
        .get(key)
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty() && s.len() <= 256)
}
impl Validate for ToolContextData {
    fn check(&self) -> Result<()> {
        invalid_if(
            self.id.trim().is_empty()
                || self.id.len() > 256
                || self.content.len() > 256
                || self.source.get("form").is_some_and(|v| !v.is_string())
                || !label(&self.source, "kind")
                || !bounded_tool_json(&self.source)
                || self.content.iter().any(|v| {
                    !bounded_tool_json(v)
                        || !label(v, "type")
                        || match v["type"].as_str() {
                            Some("text" | "reasoning") => !v["text"].is_string(),
                            Some("image" | "file") => !v["attachment"].is_object(),
                            Some("tool-call") => {
                                !label(v, "id") || !label(v, "name") || !v["arguments"].is_string()
                            }
                            Some("tool-addition" | "tool-removal") => !label(v, "toolName"),
                            _ => false,
                        }
                }),
            "tool context",
        )?;
        match self.source.get("form").and_then(Value::as_str) {
            Some("notice") => invalid_if(
                self.source["summary"]
                    .as_str()
                    .is_none_or(|s| s.encode_utf16().count() > 120 || s.contains(['\n', '\r'])),
                "context notice",
            )?,
            Some("snapshot") => invalid_if(
                self.source["sections"].as_array().is_none_or(|sections| {
                    sections
                        .iter()
                        .any(|s| !label(s, "name") || !s["text"].is_string())
                }),
                "context snapshot",
            )?,
            _ => {}
        }
        invalid_if(!bounded_tool_encoded(self), "tool context size")
    }
}
impl ToolContext {
    /// Text-only bundled routes fail explicitly for rich blocks. Host model
    /// adapters can consume the original checked blocks and attachment handles.
    pub fn model_text(&self) -> Result<String> {
        self.content
            .iter()
            .map(|v| match v["type"].as_str() {
                Some("text") => Ok(v["text"].as_str().expect("checked text")),
                _ => Err(Error::Adapter(
                    "model route does not support this tool context block".into(),
                )),
            })
            .collect::<Result<Vec<_>>>()
            .map(|parts| parts.join("\n"))
    }
}
pub(super) fn check_contexts(contexts: &[ToolContext]) -> Result<()> {
    invalid_if(
        contexts.len() > 256 || !bounded_tool_encoded(contexts),
        "tool contexts size",
    )
}
