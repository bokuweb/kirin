use kirin_model::decode_response;
use serde_json::{Value, json};
fn response(usage: Value) -> Value {
    json!({"choices":[{"message":{"content":"answer"}}],"usage":usage})
}
#[test]
fn usage_distinguishes_missing_zero_and_optional_provider_buckets() {
    let absent = decode_response(response(Value::Null)).unwrap();
    assert!(absent.usage.is_none());
    let zero = decode_response(response(json!({"prompt_tokens":0,"completion_tokens":0}))).unwrap();
    assert_eq!(
        serde_json::to_value(zero.usage.as_ref().unwrap()).unwrap(),
        json!({"inputTokens":0,"outputTokens":0})
    );
    let full=decode_response(response(json!({"prompt_tokens":10,"completion_tokens":20,"total_tokens":30,"prompt_tokens_details":{"cached_tokens":4},"completion_tokens_details":{"reasoning_tokens":7}}))).unwrap();
    assert_eq!(
        serde_json::to_value(full.usage.as_ref().unwrap()).unwrap(),
        json!({"inputTokens":10,"outputTokens":20,"totalTokens":30,"cacheReadTokens":4,"reasoningTokens":7})
    );
    for raw in [
        json!({"prompt_tokens":0,"completion_tokens":0,"prompt_tokens_details":"broken"}),
        json!({}),
        json!({"prompt_tokens":1}),
        json!({"prompt_tokens":-1,"completion_tokens":0}),
        json!({"prompt_tokens":0,"completion_tokens":0,"total_tokens":"0"}),
        json!({"prompt_tokens":0,"completion_tokens":0,"prompt_tokens_details":{"cached_tokens":-1}}),
    ] {
        assert!(decode_response(response(raw)).is_err());
    }
}
