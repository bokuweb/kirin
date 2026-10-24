use kirin_core::*;
use serde_json::json;

#[test]
fn batch_request_is_checked_before_use_and_during_deserialization() {
    let raw = json!({"principal":"p","tenant":"t","sessions":["b","a","b"],"concurrency":2});
    let query: SessionProjectionQuery = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(query.sessions, ["b", "a", "b"]);
    assert_eq!(query.concurrency, 2);
    for (key, value) in [
        ("principal", json!("")),
        ("tenant", json!("")),
        ("sessions", json!([""])),
        ("sessions", json!(["x".repeat(513)])),
        ("sessions", json!(vec!["a"; 1001])),
        ("concurrency", json!(0)),
        ("concurrency", json!(33)),
        ("unexpected", json!(true)),
    ] {
        let mut bad = raw.clone();
        bad[key] = value;
        assert!(
            serde_json::from_value::<SessionProjectionQuery>(bad).is_err(),
            "{key}"
        );
    }
    let mut bad = query.to_data();
    bad.concurrency = 0;
    assert!(SessionProjectionQuery::try_new(bad).is_err());
    let empty: SessionProjectionQuery =
        serde_json::from_value(json!({"principal":"p","tenant":"t","sessions":[]})).unwrap();
    assert_eq!(empty.concurrency, 4);
}
