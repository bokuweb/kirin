use kirin_core::*;
use proptest::prelude::*;
use serde_json::json;

#[test]
fn unsafe_budget_settings_are_rejected() {
    let mut b = BudgetData {
        model_turns: 0,
        ..Default::default()
    };
    assert!(Budget::try_new(b.clone()).is_err());
    b = BudgetData::default();
    b.finalization_ms = b.wall_time_ms;
    assert!(Budget::try_new(b.clone()).is_err());
}

#[test]
fn fingerprints_ignore_object_order_but_preserve_array_order() {
    assert_eq!(
        fingerprint("read", &json!({"a":1,"b":2})),
        fingerprint("read", &json!({"b":2,"a":1}))
    );
    assert_ne!(
        fingerprint("read", &json!([1, 2])),
        fingerprint("read", &json!([2, 1]))
    );
}

#[test]
fn schema_canonicalization_does_not_rewrite_literal_objects() {
    let spec = ToolSpec::try_read(
        "read",
        json!({"type":"object","properties":{"x":{"type":"object"}},"default":{"type":"object"}}),
    )
    .unwrap();
    let catalog = canonical_catalog(vec![spec]).unwrap();
    assert_eq!(
        catalog[0].input_schema["properties"]["x"]["required"],
        json!([])
    );
    assert!(catalog[0].input_schema["default"].get("required").is_none());
}

#[test]
fn invalid_catalog_and_arguments_fail_closed() {
    let spec = ToolSpec::try_read("read", json!({"type":"object","properties":{"x":{"type":"integer"}},"required":["x"],"additionalProperties":false})).unwrap();
    assert!(validate_arguments(&spec, &json!({"x":"1"})).is_err());
    assert!(canonical_catalog(vec![spec.clone(), spec]).is_err());
    assert!(ToolSpec::try_read("bad.name", json!({"type":"object"})).is_err());
}

#[test]
fn repair_distinguishes_started_and_unstarted_in_proposal_order_without_dispatch() {
    let mut cp = CheckpointData::default();
    let write = ToolCall::try_call("z", "write", json!({})).unwrap();
    let read = ToolCall::try_call("a", "read", json!({})).unwrap();
    cp.messages.push(
        Message::try_new(MessageData::Assistant {
            replay: None,
            reasoning: None,
            text: String::new(),
            calls: vec![write.clone(), read.clone()],
        })
        .expect("valid message"),
    );
    cp.pending.insert(
        write.id.clone(),
        PendingCall::try_new(PendingCallData {
            call: write,
            state: PendingState::Started,
        })
        .unwrap(),
    );
    cp.pending.insert(
        read.id.clone(),
        PendingCall::try_new(PendingCallData {
            call: read,
            state: PendingState::Unstarted,
        })
        .unwrap(),
    );
    let mut cp = Checkpoint::try_new(cp).unwrap();
    assert_eq!(cp.repair_interrupted(), 2);
    for (message, (id, code)) in cp.messages[1..]
        .iter()
        .zip([("z", "TOOL_OUTCOME_UNKNOWN"), ("a", "TOOL_NOT_STARTED")])
    {
        let MessageData::Tool {
            call_id, result, ..
        } = message.as_ref()
        else {
            panic!("missing recovered tool result");
        };
        assert_eq!(call_id, id);
        assert!(result.text_content().starts_with(code));
    }
    assert_eq!(cp.repair_interrupted(), 0);
    cp.validate().unwrap();
}

proptest! {
    #[test]
    fn compaction_never_creates_orphan_results(groups in 1usize..60, keep in 2usize..25) {
        let mut messages = vec![Message::try_new(MessageData::User { text:"goal".into() }).expect("valid message")];
        for i in 0..groups {
            let id = i.to_string();
            messages.push(Message::try_new(MessageData::Assistant { replay: None, reasoning: None, text:String::new(), calls:vec![ToolCall::try_call(&id,"read",json!({})).unwrap()] }).expect("valid message"));
            messages.push(Message::try_new(MessageData::Tool { call_id:id, result:ToolResult::text("data"), read_only:true }).expect("valid message"));
        }
        compact_messages(&mut messages, keep, "verified summary");
        prop_assert!(validate_messages(&messages, false).is_ok());
        prop_assert!(messages.len() <= keep.max(3));
    }
}
#[test]
fn pruning_requires_useful_savings_and_preserves_recent_and_mutation_results() {
    let mut messages = vec![
        Message::try_new(MessageData::User {
            text: "goal".into(),
        })
        .expect("valid message"),
    ];
    for i in 0..4 {
        messages.push(
            Message::try_new(MessageData::Assistant {
                replay: None,
                reasoning: None,
                text: String::new(),
                calls: vec![ToolCall::try_call(&i.to_string(), "read", json!({})).unwrap()],
            })
            .expect("valid message"),
        );
        messages.push(
            Message::try_new(MessageData::Tool {
                call_id: i.to_string(),
                result: ToolResult::text("x".repeat(1000)),
                read_only: i != 0,
            })
            .expect("valid message"),
        );
    }
    let mut data = BudgetData {
        prune_threshold: 200,
        prune_head: 50,
        prune_tail: 20,
        prune_min_reclaim: 2000,
        ..Default::default()
    };
    let budget = Budget::try_new(data.clone()).unwrap();
    let original = messages.clone();
    assert_eq!(prune_results(&mut messages, &budget), 0);
    assert_eq!(messages, original);
    data.prune_min_reclaim = 100;
    let budget = Budget::try_new(data).unwrap();
    assert!(prune_results(&mut messages, &budget) > 0);
    assert_eq!(messages[2], original[2]);
    assert_eq!(&messages[5..], &original[5..]);
    assert!(validate_messages(&messages, false).is_ok());
}

#[test]
fn pruning_preserves_explicit_presentations_and_text_block_metadata() {
    let plain = ToolResult::text("文😀".repeat(1000));
    let mut protected = vec![];
    for model_text in [Some("concise model evidence".into()), Some(String::new())] {
        protected.push(
            ToolResult::try_new(ToolResultData {
                model_text,
                ..plain.to_data()
            })
            .unwrap(),
        );
    }
    for meta in [json!(null), json!({"view":"table"})] {
        protected.push(
            ToolResult::try_new(ToolResultData {
                meta: Some(meta),
                ..plain.to_data()
            })
            .unwrap(),
        );
    }
    for field in ["annotations", "_meta", "extension"] {
        let mut data = plain.to_data();
        data.content[0][field] = json!({"source":"retained evidence"});
        protected.push(ToolResult::try_new(data).unwrap());
    }
    let mut messages = vec![];
    for (i, result) in protected.iter().chain([&plain]).enumerate() {
        let id = i.to_string();
        messages.push(
            Message::try_new(MessageData::Assistant {
                replay: None,
                reasoning: None,
                text: String::new(),
                calls: vec![ToolCall::try_call(&id, "read", json!({})).unwrap()],
            })
            .expect("valid message"),
        );
        messages.push(
            Message::try_new(MessageData::Tool {
                call_id: id,
                result: result.clone(),
                read_only: true,
            })
            .expect("valid message"),
        );
    }
    messages.extend((0..4).map(|_| {
        Message::try_new(MessageData::User {
            text: "recent".into(),
        })
        .expect("valid message")
    }));
    let budget = Budget::try_new(BudgetData {
        prune_threshold: 200,
        prune_head: 50,
        prune_tail: 20,
        prune_min_reclaim: 100,
        ..Default::default()
    })
    .unwrap();

    let reclaimed = prune_results(&mut messages, &budget);
    for (i, expected) in protected.iter().enumerate() {
        let MessageData::Tool { result, .. } = messages[i * 2 + 1].as_ref() else {
            panic!("missing tool result");
        };
        assert_eq!(result, expected);
        assert_eq!(result.identity(), expected.identity());
        assert_eq!(
            result.model_content().unwrap(),
            expected.model_content().unwrap()
        );
    }
    let MessageData::Tool { result, .. } = messages[protected.len() * 2 + 1].as_ref() else {
        panic!("missing plain result");
    };
    assert!(result.text_content().contains("older read result omitted"));
    assert_eq!(
        reclaimed,
        plain.text_content().chars().count() - result.text_content().chars().count()
    );
    assert_eq!(prune_results(&mut messages, &budget), 0);
    validate_messages(&messages, false).unwrap();
}
