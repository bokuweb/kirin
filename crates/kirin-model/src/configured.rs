use crate::*;
use serde::{
    Deserialize, Serialize,
    de::{MapAccess, Visitor},
};
use std::collections::BTreeMap;

// Retain duplicate object entries until they have been checked. Going through
// serde_json::Value directly would silently discard nested duplicates before
// the protocol-specific configuration can validate them.
#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum ConfigValue {
    Null(()),
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<ConfigValue>),
    Object(ConfigFields),
}

#[derive(Serialize)]
#[serde(transparent)]
struct ConfigFields(BTreeMap<String, ConfigValue>);

impl<'de> Deserialize<'de> for ConfigFields {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct ConfigMap;
        impl<'de> Visitor<'de> for ConfigMap {
            type Value = ConfigFields;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a model configuration object with unique fields")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut fields = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<String, ConfigValue>()? {
                    if fields.insert(key, value).is_some() {
                        return Err(serde::de::Error::custom(
                            "duplicate model configuration field",
                        ));
                    }
                }
                Ok(ConfigFields(fields))
            }
        }
        deserializer.deserialize_map(ConfigMap)
    }
}

/// Explicit wire protocol selection; absence of protocol retains legacy configs.
#[derive(Clone, Serialize)]
#[serde(tag = "protocol", rename_all = "snake_case")]
pub enum ModelConfig {
    ChatCompletions(OpenAiConfig),
    Messages(MessagesConfig),
}
impl<'de> Deserialize<'de> for ModelConfig {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let mut value = serde_json::to_value(ConfigFields::deserialize(deserializer)?)
            .map_err(serde::de::Error::custom)?;
        let object = value
            .as_object_mut()
            .ok_or_else(|| serde::de::Error::custom("model configuration must be an object"))?;
        let protocol = object
            .remove("protocol")
            .unwrap_or(json!("chat_completions"));
        match protocol.as_str() {
            Some("chat_completions") => serde_json::from_value(value)
                .map(Self::ChatCompletions)
                .map_err(serde::de::Error::custom),
            Some("messages") => serde_json::from_value(value)
                .map(Self::Messages)
                .map_err(serde::de::Error::custom),
            _ => Err(serde::de::Error::custom("unknown model protocol")),
        }
    }
}
pub struct ConfiguredModel {
    inner: Box<dyn Model>,
}
impl ConfiguredModel {
    pub fn try_new(config: ModelConfig) -> Result<Self> {
        Ok(Self {
            inner: match config {
                ModelConfig::ChatCompletions(config) => Box::new(OpenAiModel::try_new(config)?),
                ModelConfig::Messages(config) => Box::new(MessagesModel::try_new(config)?),
            },
        })
    }
}
#[async_trait]
impl Model for ConfiguredModel {
    async fn complete(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<ModelResponse> {
        self.inner.complete(request, cancel).await
    }
    async fn complete_streaming(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
        observer: &dyn ModelObserver,
    ) -> Result<ModelResponse> {
        self.inner
            .complete_streaming(request, cancel, observer)
            .await
    }
}
