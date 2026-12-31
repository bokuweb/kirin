//! Immutable tool results, canonical values and dispatch-local result identity.
use super::{
    Error, MAX_JSON_DEPTH, Result, Validate, bounded_json_depth, bounded_json_encoded, invalid_if,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultData {
    #[serde(default)]
    pub content: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    /// Canonical native tool value. Explicit JSON null differs from absence.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_json"
    )]
    pub value: Option<Value>,
    /// Host presentation metadata; never an alternative source of tool data.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_json"
    )]
    pub meta: Option<Value>,
    /// Optional model-facing projection. Canonical content remains available to hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_text: Option<String>,
    /// Separate producer-authored user messages, committed after the tool batch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_contexts: Vec<super::ToolContext>,
    /// Successful tool execution requests that this agent turn end after its batch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub concludes_turn: bool,
    #[serde(default)]
    pub is_error: bool,
}

// Borrow checked fields; host contexts never belong to the result presentation.
// Keep wire parity with ToolResultData when additional_contexts is empty.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolPresentation<'a> {
    content: &'a [Value],
    #[serde(skip_serializing_if = "Option::is_none")]
    structured_content: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    meta: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_text: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    concludes_turn: bool,
    is_error: bool,
}
pub(super) fn present_json<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

/// Opaque process-local identity. Cloning preserves it; reconstruction and
/// deserialization mint fresh identities. It has no wire representation.
#[derive(Clone)]
pub struct ToolResultIdentity(std::sync::Arc<()>);
impl PartialEq for ToolResultIdentity {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for ToolResultIdentity {}
impl std::fmt::Debug for ToolResultIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ToolResultIdentity")
    }
}
/// Validated immutable result with a non-serializable canonicalization identity.
#[derive(Debug, Clone, Serialize)]
#[serde(transparent)]
pub struct ToolResult {
    data: ToolResultData,
    #[serde(skip)]
    identity: ToolResultIdentity,
}
impl ToolResult {
    pub fn try_new(data: ToolResultData) -> Result<Self> {
        Validate::check(&data)?;
        Ok(Self {
            data,
            identity: ToolResultIdentity(std::sync::Arc::new(())),
        })
    }
    pub fn validate(&self) -> Result<()> {
        Validate::check(&self.data)
    }
    pub fn into_data(self) -> ToolResultData {
        self.data
    }
    pub fn to_data(&self) -> ToolResultData {
        self.data.clone()
    }
    pub fn identity(&self) -> ToolResultIdentity {
        self.identity.clone()
    }
}
impl std::ops::Deref for ToolResult {
    type Target = ToolResultData;
    fn deref(&self) -> &Self::Target {
        &self.data
    }
}
impl TryFrom<ToolResultData> for ToolResult {
    type Error = Error;
    fn try_from(data: ToolResultData) -> Result<Self> {
        Self::try_new(data)
    }
}
impl<'de> Deserialize<'de> for ToolResult {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        Self::try_new(ToolResultData::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}
impl PartialEq for ToolResult {
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data
    }
}
impl ToolResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self::try_new(ToolResultData {
            content: vec![json!({"type":"text","text":text.into()})],
            structured_content: None,
            value: None,
            meta: None,
            model_text: None,
            additional_contexts: vec![],
            concludes_turn: false,
            is_error: false,
        })
        .expect("text is valid content")
    }
    pub fn error(text: impl Into<String>) -> Self {
        Self::try_new(ToolResultData {
            is_error: true,
            ..Self::text(text).into_data()
        })
        .expect("error is valid content")
    }
    pub fn text_content(&self) -> String {
        self.content
            .iter()
            .filter_map(|v| v.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub fn model_content(&self) -> Result<String> {
        match &self.model_text {
            Some(text) => Ok(text.clone()),
            None => Ok(serde_json::to_string(&self.presentation(false))?),
        }
    }
    fn presentation(&self, concludes_turn: bool) -> ToolPresentation<'_> {
        ToolPresentation {
            content: &self.content,
            structured_content: self.structured_content.as_ref(),
            value: self.value.as_ref(),
            meta: self.meta.as_ref(),
            model_text: self.model_text.as_deref(),
            concludes_turn,
            is_error: self.is_error,
        }
    }
    pub(crate) fn presentation_within(&self, bytes: usize) -> bool {
        bounded_json_encoded(&self.presentation(self.concludes_turn), bytes)
    }
    pub fn try_with_contexts(self, contexts: Vec<super::ToolContext>) -> Result<Self> {
        Self::try_new(ToolResultData {
            additional_contexts: contexts,
            ..self.into_data()
        })
    }
    pub fn try_with_conclusion(self, concludes_turn: bool) -> Result<Self> {
        Self::try_new(ToolResultData {
            concludes_turn,
            ..self.into_data()
        })
    }
    pub fn data(&self) -> Value {
        self.value
            .as_ref()
            .or(self.structured_content.as_ref())
            .cloned()
            .unwrap_or_else(|| json!({"text":self.text_content()}))
    }

    /// Keep verification independent of large presentation fields. Check the
    /// encoded size before cloning structured data or joining text blocks.
    pub(crate) fn verification_data(&self, bytes: usize) -> Option<Value> {
        if self.is_error {
            return None;
        }
        if let Some(value) = self.value.as_ref().or(self.structured_content.as_ref()) {
            return bounded_json_encoded(value, bytes).then(|| value.clone());
        }
        self.presentation_within(bytes).then(|| self.data())
    }
}

// Bound native payloads before serialization/recursive schema evaluation.
pub(super) fn bounded_tool_json(value: &Value) -> bool {
    fn visit(value: &Value, depth: usize, budget: &mut usize) -> bool {
        if depth > MAX_JSON_DEPTH {
            return false;
        }
        let cost = match value {
            Value::String(s) => s.len().saturating_add(2),
            Value::Array(items) => {
                if items.len() > *budget {
                    return false;
                }
                items.len().saturating_add(1)
            }
            Value::Object(items) => {
                if items.len() > *budget {
                    return false;
                }
                items
                    .keys()
                    .fold(2usize, |n, k| n.saturating_add(k.len().saturating_add(3)))
            }
            _ => 1,
        };
        let Some(left) = budget.checked_sub(cost) else {
            return false;
        };
        *budget = left;
        match value {
            Value::Array(items) => items.iter().all(|v| visit(v, depth + 1, budget)),
            Value::Object(items) => items.values().all(|v| visit(v, depth + 1, budget)),
            _ => true,
        }
    }
    // Bound traversal by depth and bytes, without a width-proportional heap stack.
    visit(value, 0, &mut 2_000_000) && bounded_tool_encoded(value)
}
pub(super) fn bounded_tool_encoded(value: &(impl Serialize + ?Sized)) -> bool {
    bounded_json_encoded(value, 2_000_000)
}
impl Validate for ToolResultData {
    fn check(&self) -> Result<()> {
        super::tool_context::check_contexts(&self.additional_contexts)?;
        invalid_if(
            self.concludes_turn && self.is_error
                || self.value.is_some() && (self.structured_content.is_some() || self.is_error)
                || self
                    .value
                    .iter()
                    .chain(self.meta.iter())
                    .any(|v| !bounded_tool_json(v))
                || self.content.iter().any(|v| {
                    !bounded_json_depth(v)
                        || v.get("type").and_then(Value::as_str).is_none()
                        || v.get("type") == Some(&json!("text"))
                            && v.get("text").and_then(Value::as_str).is_none()
                })
                || self
                    .model_text
                    .as_ref()
                    .is_some_and(|s| s.len() > 2_000_000)
                || self
                    .structured_content
                    .as_ref()
                    .is_some_and(|v| !v.is_object() || !bounded_json_depth(v)),
            "tool result",
        )
    }
}
