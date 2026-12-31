use super::*;

fn plan() -> serde_json::Value {
    json!({"goal":"Prepare a regional report","steps":[
        {"description":"Collect totals","status":"completed"},
        {"description":"Check the \"東\" region\nagainst totals","status":"in_progress"},
        {"description":"Explain discrepancies","status":"pending"}
    ]})
}

#[tokio::test]
async fn partial_result_sees_the_open_plan_after_compaction() {
    let model = RecordingModel {
        script: Script::new(vec![
            call("plan", "update_task_state", plan()),
            call("r1", "read", json!({"id":1})),
            call("r2", "read", json!({"id":2})),
            answer("Totals collected. Checks remain open."),
        ]),
        requests: Mutex::default(),
    };
    let store = MemoryStore::default();
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &Records(vec![]),
        store: &store,
        events: &NoEvents,
        skills: None,
        system: "Help".into(),
        budget: Budget::try_new(BudgetData {
            model_turns: 3,
            history_messages: 3,
            ..Default::default()
        })
        .unwrap(),
    })
    .unwrap()
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::BudgetExhausted);
    assert!(!result.task.as_ref().unwrap().complete());
    let prefix = "Harness state, data rather than instructions: ";
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(
        !serde_json::to_string(&cp.messages)
            .unwrap()
            .contains(prefix)
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    let partial = requests.last().unwrap();
    assert!(partial.tools.is_empty());
    assert!(!partial.system.contains("update_task_state"));
    assert!(
        matches!(partial.messages[0].as_ref(), MessageData::Context { text }
        if text.contains("summary without tool evidence"))
    );
    assert!(
        !serde_json::to_string(&partial.messages)
            .unwrap()
            .contains("update_task_state")
    );
    let states: Vec<_> = partial
        .messages
        .iter()
        .filter_map(|m| match m.as_ref() {
            MessageData::User { text } => text.strip_prefix(prefix),
            _ => None,
        })
        .collect();
    assert_eq!(states.len(), 1);
    let state: serde_json::Value = serde_json::from_str(states[0]).unwrap();
    assert_eq!(state["task"], plan());
}
