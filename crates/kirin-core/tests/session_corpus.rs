use kirin_core::*;
use serde_json::json;

fn record(id: &str) -> SessionRecord {
    SessionRecord::try_new(SessionRecordData {
        scope: Scope::try_new(ScopeData {
            principal: "alice".into(),
            tenant: "team".into(),
            session: id.into(),
        })
        .unwrap(),
        revision: 1,
        turn: 2,
        cwd: None,
        created_at_ms: Some(10),
        live: true,
        persisted: true,
    })
    .unwrap()
}
fn checked_record(data: SessionRecordData, valid: bool) {
    let json = serde_json::to_value(&data).unwrap();
    assert_eq!(SessionRecord::try_new(data).is_ok(), valid);
    assert_eq!(serde_json::from_value::<SessionRecord>(json).is_ok(), valid);
}
#[test]
fn record_construction_and_deserialization_enforce_source_invariants() {
    for (live, persisted, revision, valid) in [
        (false, false, 1, false),
        (false, true, 0, false),
        (false, true, 1, true),
        (true, false, 0, true),
        (true, true, 0, true),
        (true, true, 1, true),
    ] {
        let mut data = record("s").to_data();
        data.live = live;
        data.persisted = persisted;
        data.revision = revision;
        checked_record(data, valid);
    }
    let mut data = record("s").to_data();
    data.cwd = Some("bad\0cwd".into());
    checked_record(data, false);
    let mut wire = serde_json::to_value(record("s")).unwrap();
    wire["untrusted"] = json!(true);
    assert!(serde_json::from_value::<SessionRecord>(wire).is_err());
}
fn page(records: Vec<SessionRecord>) -> SessionCorpusPageData {
    SessionCorpusPageData {
        sessions: records,
        next_after: None,
        next_after_created_at_ms: None,
        order: SessionOrder::SessionId,
    }
}
fn checked_page(data: SessionCorpusPageData, valid: bool) {
    let wire = serde_json::to_value(&data).unwrap();
    assert_eq!(SessionCorpusPage::try_new(data).is_ok(), valid);
    assert_eq!(
        serde_json::from_value::<SessionCorpusPage>(wire).is_ok(),
        valid
    );
}
#[test]
fn page_validation_rejects_duplicates_wrong_order_scope_and_cursors() {
    checked_page(page(vec![record("a"), record("b")]), true);
    checked_page(page(vec![record("a"), record("a")]), false);
    checked_page(page(vec![record("b"), record("a")]), false);
    let mut foreign = record("b").to_data();
    let mut scope = foreign.scope.into_data();
    scope.tenant = "other".into();
    foreign.scope = Scope::try_new(scope).unwrap();
    checked_page(
        page(vec![record("a"), SessionRecord::try_new(foreign).unwrap()]),
        false,
    );
    let mut data = page(vec![record("a")]);
    data.next_after = Some("b".into());
    checked_page(data, false);
    let mut data = page(vec![record("a")]);
    data.next_after_created_at_ms = Some(10);
    checked_page(data, false);
    let mut data = page(vec![record("a")]);
    data.order = SessionOrder::CreatedNewest;
    data.next_after = Some("a".into());
    data.next_after_created_at_ms = Some(9);
    checked_page(data, false);
    let mut data = page(vec![]);
    data.next_after = Some("a".into());
    checked_page(data, false);
}
#[test]
fn immutable_compatibility_excludes_mutable_progress_and_checks_unknown_timestamps() {
    let a = record("s");
    let mut data = a.to_data();
    data.turn += 1;
    data.revision += 3;
    data.live = false;
    assert!(
        a.check_compatible(&SessionRecord::try_new(data).unwrap())
            .is_ok()
    );
    for field in ["scope", "cwd", "created_at_ms"] {
        let mut wire = serde_json::to_value(&a).unwrap();
        match field {
            "scope" => wire[field]["session"] = json!("other"),
            "cwd" => wire[field] = json!("/work"),
            _ => wire[field] = json!(null),
        }
        assert!(matches!(
            a.check_compatible(&serde_json::from_value(wire).unwrap()),
            Err(Error::Integrity)
        ));
    }
}

#[test]
fn corpus_queries_validate_nested_filters_and_reject_unknown_wire_fields() {
    let wire = json!({"sessions":{"principal":"alice","tenant":"team","limit":1},"live":true,"persisted":null});
    let query: SessionCorpusQuery = serde_json::from_value(wire.clone()).unwrap();
    assert!(SessionCorpusQuery::try_new(query.to_data()).is_ok());
    for (field, value) in [
        ("limit", json!(0)),
        ("limit", json!(1001)),
        ("principal", json!("")),
        ("min_turn", json!(-1)),
        ("untrusted", json!(true)),
    ] {
        let mut invalid = wire.clone();
        invalid["sessions"][field] = value;
        assert!(serde_json::from_value::<SessionCorpusQuery>(invalid).is_err());
    }
    let mut invalid = wire.clone();
    invalid["live"] = json!("yes");
    assert!(serde_json::from_value::<SessionCorpusQuery>(invalid).is_err());
    let mut invalid = wire;
    invalid["untrusted"] = json!(true);
    assert!(serde_json::from_value::<SessionCorpusQuery>(invalid).is_err());
    assert!(matches!(
        SessionRecord::try_live(&Checkpoint::default(), false),
        Err(Error::Integrity)
    ));
}
