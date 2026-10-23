use kirin_core::*;
use proptest::prelude::*;
use serde_json::{Value, json};
#[test]
fn construction_and_deserialization_enforce_the_same_invariants() {
    for (kind, value) in [
        ("scope", json!({"principal":"","tenant":"t","session":"s"})),
        ("call", json!({"id":"1","name":"bad.name","arguments":{}})),
        ("call", json!({"id":"1","name":"read","arguments":[]})),
        ("budget", json!({"model_turns":0})),
        ("budget", json!({"wall_time_ms":10,"finalization_ms":10})),
        ("task", json!({"goal":"g","steps":[]})),
        (
            "verification",
            json!({"tool":"read","arguments":{},"expected":{}}),
        ),
        (
            "checkpoint",
            json!({"pending":{"1":{"call":{"id":"1","name":"read","arguments":{}},"state":{"status":"started"}}}}),
        ),
        ("result", json!({"content":[{"type":"text","text":3}]})),
    ] {
        let failed = match kind {
            "scope" => serde_json::from_value::<Scope>(value).is_err(),
            "call" => serde_json::from_value::<ToolCall>(value).is_err(),
            "budget" => serde_json::from_value::<Budget>(value).is_err(),
            "task" => serde_json::from_value::<TaskState>(value).is_err(),
            "verification" => serde_json::from_value::<Verification>(value).is_err(),
            "checkpoint" => serde_json::from_value::<Checkpoint>(value).is_err(),
            _ => serde_json::from_value::<ToolResult>(value).is_err(),
        };
        assert!(failed, "accepted invalid {kind}");
    }
    assert!(
        Scope::try_new(ScopeData {
            principal: "".into(),
            tenant: "t".into(),
            session: "s".into()
        })
        .is_err()
    );
    assert!(ToolCall::try_call("id", "read", json!([])).is_err());
}
proptest! {
    #[test]
    fn accepted_calls_round_trip_without_losing_validity(id in ".{0,300}",name in ".{0,150}",object in any::<bool>()) {
        let data=ToolCallData {id,name,arguments:if object {json!({})}else{Value::Null}};
        let wire=serde_json::to_value(&data).unwrap();
        let direct=ToolCall::try_new(data);let decoded=serde_json::from_value::<ToolCall>(wire);
        prop_assert_eq!(direct.is_ok(),decoded.is_ok());
        if let Ok(value)=direct {prop_assert!(value.validate().is_ok());prop_assert_eq!(value,decoded.unwrap());}
    }
}
#[test]
fn operational_bounds_and_cross_field_result_invariants_are_validated() {
    let b = BudgetData {
        tool_timeout_ms: u64::MAX,
        ..Default::default()
    };
    assert!(Budget::try_new(b).is_err());
    let mut result = json!({"output":"done","termination":"final_response","revision":1,"progress":Progress::default(),"pending":[],"verifications":[],"task":null,"extensions":{}});
    assert!(serde_json::from_value::<RunResult>(result.clone()).is_ok());
    result["termination"] = json!("approval_pending");
    assert!(serde_json::from_value::<RunResult>(result.clone()).is_err());
    result["termination"] = json!("final_response");
    result["verifications"] = json!([{"mutation_id":"write", "arguments":{}, "verification":{"tool":"read","arguments":{},"expected":{"/value":1}}, "result":null}]);
    assert!(
        serde_json::from_value::<Vec<PendingVerification>>(result["verifications"].clone()).is_ok()
    );
    assert!(serde_json::from_value::<RunResult>(result).is_err());
    assert!(
        ModelRequest::try_new(ModelRequestData {
            system: "".into(),
            messages: vec![],
            tools: vec![],
            max_output_tokens: 1
        })
        .is_err()
    );
    assert!(
        SkillInfo::try_new(SkillInfoData {
            display_name: None,
            name: "../escape".into(),
            description: "x".into(),
            digest: digest("x"),
            model_invocable: true,
            user_invocable: true,
        })
        .is_err()
    );
}

#[test]
fn verification_pointers_and_templates_are_validated_before_construction() {
    for pointer in ["value", "/value~", "/value~2"] {
        for value in [
            json!({"tool":"read","arguments":{},"expected":{pointer:1}}),
            json!({"tool":"read","arguments":{"id":{"$args":pointer}},"expected":{"/value":1}}),
            json!({"tool":"read","arguments":{},"expected":{"/value":{"$result":pointer}}}),
        ] {
            assert!(
                serde_json::from_value::<Verification>(value).is_err(),
                "{pointer}"
            );
        }
    }
    assert!(serde_json::from_value::<Verification>(json!({"tool":"read","arguments":{"id":{"$args":"/a~1b/~0"}},"expected":{"":1,"/a~1b/~0":2}})).is_ok());
}

#[test]
fn invocation_policy_and_checkpoint_origins_are_validated_at_deserialization() {
    let legacy = json!({"name":"research","description":"Research","digest":digest("one")});
    let info: SkillInfo = serde_json::from_value(legacy.clone()).unwrap();
    assert!(info.permits(SkillOrigin::Model));
    assert!(info.permits(SkillOrigin::User));
    for field in ["model_invocable", "user_invocable"] {
        let mut malformed = legacy.clone();
        malformed[field] = json!("false");
        assert!(serde_json::from_value::<SkillInfo>(malformed).is_err());
    }
    let mut typo = legacy;
    typo["modelInvocable"] = json!(false);
    assert!(serde_json::from_value::<SkillInfo>(typo).is_err());
    let mut cp = CheckpointData::default();
    cp.skill_origins
        .insert("research".into(), SkillOrigin::User);
    assert!(Checkpoint::try_new(cp.clone()).is_err());
    cp.active_skills.insert("research".into(), digest("one"));
    let checkpoint = Checkpoint::try_new(cp).unwrap();
    let mut encoded = serde_json::to_value(checkpoint).unwrap();
    encoded["skill_origins"]["research"] = json!("administrator");
    assert!(serde_json::from_value::<Checkpoint>(encoded.clone()).is_err());
    encoded.as_object_mut().unwrap().remove("skill_origins");
    // Older histories remain loadable; absent provenance is treated as model origin.
    assert!(
        serde_json::from_value::<Checkpoint>(encoded)
            .unwrap()
            .skill_origins
            .is_empty()
    );
}

#[test]
fn truncated_response_cannot_construct_or_deserialize_executable_calls() {
    let call = ToolCall::try_call("discard", "read", json!({})).unwrap();
    let raw = json!({"text":"partial","calls":[call],"input_tokens":1,"output_tokens":2,"finish":"max_tokens"});
    assert!(serde_json::from_value::<ModelResponse>(raw).is_err());
    assert!(
        ModelResponse::try_new(ModelResponseData {
            finish: ModelFinish::MaxTokens,
            calls: vec![ToolCall::try_call("discard", "read", json!({})).unwrap()],
            ..Default::default()
        })
        .is_err()
    );
    let old: ModelResponse =
        serde_json::from_value(json!({"text":"old","calls":[],"input_tokens":1,"output_tokens":2}))
            .unwrap();
    assert_eq!(old.finish, ModelFinish::Complete);
    assert!(serde_json::to_value(old).unwrap().get("finish").is_none());
}
