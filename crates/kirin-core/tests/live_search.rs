use kirin_core::*;
use serde_json::{Value, json};
fn corpus() -> Value {
    json!({"search":{"sessions":{"principal":"p","tenant":"t","limit":1},"text":"red","snippet_chars":20}})
}
fn messages() -> Value {
    json!({"search":{"scope":{"principal":"p","tenant":"t","session":"a"},"text":"red","limit":1,"snippet_chars":20}})
}
fn cursor(request_digest: String) -> SessionSearchCursor {
    SessionSearchCursor::try_new(SessionSearchCursorData {
        request_digest,
        corpus_digest: "a".repeat(64),
        offset: 1,
    })
    .unwrap()
}
#[test]
fn endpoint_options_and_nested_cursor_are_checked_on_construction_and_serde() {
    let q: SessionCorpusSearchQuery = serde_json::from_value(corpus()).unwrap();
    let m: SessionLiveMessageSearchQuery = serde_json::from_value(messages()).unwrap();
    assert_ne!(q.request_digest(), m.request_digest());
    assert_ne!(q.request_digest(), q.search.request_digest());
    assert_ne!(m.request_digest(), m.search.request_digest());
    let mut data = q.to_data();
    data.cursor = Some(cursor(q.request_digest()));
    let bound = SessionCorpusSearchQuery::try_new(data.clone()).unwrap();
    assert!(
        serde_json::from_value::<SessionCorpusSearchQuery>(serde_json::to_value(&bound).unwrap())
            .is_ok()
    );
    for field in ["live", "persisted", "text", "limit", "endpoint", "inner"] {
        let mut invalid = data.clone();
        match field {
            "live" => invalid.live = Some(true),
            "persisted" => invalid.persisted = Some(false),
            "endpoint" => invalid.cursor = Some(cursor(m.request_digest())),
            "inner" => {
                let mut inner = invalid.search.to_data();
                inner.cursor = Some(cursor(inner_query_digest(&invalid.search)));
                invalid.search = SessionSearchQuery::try_new(inner).unwrap();
            }
            _ => {
                let mut wire = serde_json::to_value(&invalid.search).unwrap();
                if field == "text" {
                    wire["text"] = json!("blue");
                } else {
                    wire["sessions"]["limit"] = json!(2);
                }
                invalid.search = serde_json::from_value(wire).unwrap();
            }
        }
        assert!(
            SessionCorpusSearchQuery::try_new(invalid.clone()).is_err(),
            "{field}"
        );
        assert!(
            serde_json::from_value::<SessionCorpusSearchQuery>(
                serde_json::to_value(invalid).unwrap()
            )
            .is_err(),
            "{field}"
        );
    }
    let mut data = m.to_data();
    data.cursor = Some(cursor(q.request_digest()));
    assert!(SessionLiveMessageSearchQuery::try_new(data.clone()).is_err());
    assert!(
        serde_json::from_value::<SessionLiveMessageSearchQuery>(
            serde_json::to_value(data).unwrap()
        )
        .is_err()
    );
    for mut wire in [corpus(), messages()] {
        wire["unknown"] = json!(true);
        assert!(serde_json::from_value::<SessionCorpusSearchQuery>(wire.clone()).is_err());
        assert!(serde_json::from_value::<SessionLiveMessageSearchQuery>(wire).is_err());
    }
}
fn inner_query_digest(q: &SessionSearchQuery) -> String {
    q.request_digest()
}
fn hit(id: &str, index: usize, count: usize) -> SessionCorpusSearchHit {
    serde_json::from_value(json!({"session":{"scope":{"principal":"p","tenant":"t","session":id},"revision":0,"turn":1,"cwd":null,"created_at_ms":null,"live":true,"persisted":false},"message_index":index,"kind":"user","snippet":"red","match_count":count,"document_chars":7})).unwrap()
}
#[test]
fn pages_and_hits_reject_invalid_identity_order_and_source_data() {
    let a = hit("a", 2, 2);
    let b = hit("b", 0, 1);
    assert!(a.clone().try_committed().is_err());
    let valid = SessionCorpusSearchPageData {
        hits: vec![a.clone(), b.clone()],
        next_cursor: None,
    };
    assert!(SessionCorpusSearchPage::try_new(valid.clone()).is_ok());
    for hits in [vec![b.clone(), a.clone()], vec![a.clone(), a.clone()]] {
        let data = SessionCorpusSearchPageData {
            hits,
            next_cursor: None,
        };
        assert!(SessionCorpusSearchPage::try_new(data.clone()).is_err());
        assert!(
            serde_json::from_value::<SessionCorpusSearchPage>(serde_json::to_value(data).unwrap())
                .is_err()
        );
    }
    for (field, value) in [
        ("match_count", json!(0)),
        ("match_count", json!(8)),
        ("snippet", json!("")),
        ("snippet", json!("\u{fdd0}")),
        ("document_chars", json!(0)),
    ] {
        let mut wire = serde_json::to_value(&a).unwrap();
        wire[field] = value;
        assert!(
            serde_json::from_value::<SessionCorpusSearchHit>(wire).is_err(),
            "{field}"
        );
    }
    let mut wire = serde_json::to_value(&a).unwrap();
    wire["session"]["live"] = json!(false);
    assert!(serde_json::from_value::<SessionCorpusSearchHit>(wire).is_err());
    let first = SessionLiveMessageSearchPageData {
        session: a.session.clone(),
        hits: vec![a.clone(), hit("a", 1, 1)],
        next_cursor: None,
    };
    assert!(SessionLiveMessageSearchPage::try_new(first.clone()).is_ok());
    for hits in [vec![a.clone(), b], vec![a.clone(), a.clone()]] {
        let data = SessionLiveMessageSearchPageData {
            hits,
            ..first.clone()
        };
        assert!(SessionLiveMessageSearchPage::try_new(data.clone()).is_err());
        assert!(
            serde_json::from_value::<SessionLiveMessageSearchPage>(
                serde_json::to_value(data).unwrap()
            )
            .is_err()
        );
    }
    let data = SessionCorpusSearchPageData {
        hits: vec![],
        next_cursor: Some(cursor("a".repeat(64))),
    };
    assert!(SessionCorpusSearchPage::try_new(data).is_err());
}
