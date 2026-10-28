use kirin_model::{ConfiguredModel, ModelConfig};
use serde_json::json;

#[test]
fn nested_duplicate_thinking_fields_are_rejected_before_model_construction() {
    for protocol in [None, Some("chat_completions"), Some("messages")] {
        for thinking in [
            r#"{"type":"enabled","type":"disabled"}"#,
            r#"{"type":"disabled","ty\u0070e":"enabled"}"#,
        ] {
            let selection = protocol
                .map(|protocol| format!(r#""protocol":"{protocol}","#))
                .unwrap_or_default();
            let raw = format!(
                r#"{{{selection}"endpoint":"http://localhost/","model":"test","thinking":{thinking}}}"#
            );
            assert!(serde_json::from_str::<ModelConfig>(&raw).is_err(), "{raw}");
        }
    }
    for thinking in [
        r#"{"type":"enabled","budget_tokens":0,"budget_tokens":2048}"#,
        r#"{"type":"enabled","budget_tokens":2048,"budget_tokens":2048}"#,
        r#"{"type":"enabled","budget_tokens":0,"budget_\u0074okens":2048}"#,
    ] {
        // Protocol selection can occur after the nested value in the wire input.
        let raw = format!(
            r#"{{"thinking":{thinking},"endpoint":"http://localhost/","model":"test","protocol":"messages"}}"#
        );
        assert!(serde_json::from_str::<ModelConfig>(&raw).is_err(), "{raw}");
    }
}

#[test]
fn unique_configuration_values_keep_protocol_and_null_semantics() {
    for protocol in [None, Some("chat_completions"), Some("messages")] {
        for thinking in [
            json!(null),
            json!({"type":"enabled"}),
            json!({"type":"disabled"}),
        ] {
            let mut value = json!({
                "endpoint":"http://localhost/","model":"gemma-4-31b",
                "thinking":thinking,"stream_idle_timeout_ms":1
            });
            if let Some(protocol) = protocol {
                value["protocol"] = json!(protocol);
            }
            let config: ModelConfig = serde_json::from_str(&value.to_string()).unwrap();
            let serialized = serde_json::to_value(&config).unwrap();
            if thinking.is_null() {
                assert!(serialized.get("thinking").is_none());
            } else {
                assert_eq!(serialized["thinking"], thinking);
            }
            ConfiguredModel::try_new(config).unwrap();
        }
    }
    let value = json!({
        "protocol":"messages","endpoint":"http://localhost/","model":"deepseek-flash",
        "thinking":{"type":"enabled","budget_tokens":2048},
        "beta":["interleaved-thinking-2025-05-14"],"stream":true
    });
    let config: ModelConfig = serde_json::from_str(&value.to_string()).unwrap();
    let serialized = serde_json::to_value(&config).unwrap();
    for key in ["thinking", "beta", "stream"] {
        assert_eq!(serialized[key], value[key]);
    }
    ConfiguredModel::try_new(config).unwrap();
}
