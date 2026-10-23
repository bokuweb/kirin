use super::*;
use kirin_runtime::ScopeEffect;
use std::collections::BTreeMap;

#[tokio::test]
async fn shared_async_effect_histories_match_actual_cordis() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../fixtures/deepseek_scope_effects.json")).unwrap();
    for case in cases {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let root = runtime.try_scope(layer("root"), 16).unwrap();
        let child = root.try_child(layer("child"), 16).unwrap();
        let peer = runtime.try_scope(layer("peer"), 16).unwrap();
        let scopes = [root, child, peer];
        let events = Arc::new(Mutex::new(Vec::<String>::new()));
        let mut gates = BTreeMap::new();
        let mut releases = BTreeMap::new();
        for gate in case["gates"].as_array().unwrap() {
            let (send, receive) = oneshot::channel();
            gates.insert(gate.as_str().unwrap().to_owned(), receive);
            releases.insert(gate.as_str().unwrap().to_owned(), send);
        }
        let mut effects = BTreeMap::<String, ScopeEffect>::new();
        let mut calls = BTreeMap::<String, tokio::task::JoinHandle<Result<()>>>::new();
        for command in case["commands"].as_array().unwrap() {
            let id = command["id"].as_str().unwrap_or("");
            let call = command["call"].as_str().unwrap_or("");
            let node = command["scope"].as_u64().unwrap_or(0) as usize;
            match command["op"].as_str().unwrap() {
                "effect" => {
                    let id = id.to_owned();
                    let labels: Vec<_> = command["labels"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_str().unwrap().to_owned())
                        .collect();
                    let mut setup_gate = command["setup_gate"]
                        .as_str()
                        .map(|g| gates.remove(g).unwrap());
                    let mut cleanup_gate = command["cleanup_gate"]
                        .as_str()
                        .map(|g| gates.remove(g).unwrap());
                    let effect = scopes[node]
                        .try_effect({
                            let events = events.clone();
                            let id = id.clone();
                            move |setup| async move {
                                for (index, label) in labels.iter().enumerate() {
                                    if index == 1
                                        && let Some(gate) = setup_gate.take()
                                    {
                                        events.lock().unwrap().push(format!("{id}:setup-wait"));
                                        gate.await.map_err(|_| Error::Integrity)?;
                                        events.lock().unwrap().push(format!("{id}:setup-ready"));
                                    }
                                    let gate = if index + 1 == labels.len() {
                                        cleanup_gate.take()
                                    } else {
                                        None
                                    };
                                    setup.defer({
                                        let events = events.clone();
                                        let id = id.clone();
                                        let label = label.clone();
                                        move || async move {
                                            events
                                                .lock()
                                                .unwrap()
                                                .push(format!("{id}:{label}:start"));
                                            if let Some(gate) = gate {
                                                gate.await.map_err(|_| Error::Integrity)?;
                                            }
                                            events
                                                .lock()
                                                .unwrap()
                                                .push(format!("{id}:{label}:end"));
                                            Ok(())
                                        }
                                    })?;
                                }
                                Ok(())
                            }
                        })
                        .unwrap();
                    effects.insert(id, effect);
                }
                "ready" => effects[id].ready().await.unwrap(),
                "claim_effect" => {
                    let effect = effects[id].clone();
                    calls.insert(
                        call.to_owned(),
                        tokio::spawn(async move { effect.dispose().await }),
                    );
                }
                "claim_scope" => {
                    let scope = scopes[node].clone();
                    calls.insert(
                        call.to_owned(),
                        tokio::spawn(async move { scope.dispose().await }),
                    );
                }
                "pending" => assert!(
                    timeout(Duration::from_millis(20), calls.get_mut(call).unwrap())
                        .await
                        .is_err(),
                    "{case}, {command}"
                ),
                "wait" => timeout(Duration::from_secs(5), calls.remove(call).unwrap())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap(),
                "release" => releases
                    .remove(command["gate"].as_str().unwrap())
                    .unwrap()
                    .send(())
                    .unwrap(),
                "settle" => tokio::time::sleep(Duration::from_millis(20)).await,
                "forget" => {
                    effects.remove(id);
                }
                "events" => {
                    let selected: Vec<_> = events
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|e| e.starts_with(&format!("{id}:")))
                        .cloned()
                        .collect();
                    assert_eq!(json!(selected), command["expected"], "{case}, {command}");
                }
                op => panic!("unknown fixture command {op}"),
            }
        }
        for scope in scopes {
            timeout(Duration::from_secs(5), scope.dispose())
                .await
                .unwrap()
                .unwrap();
        }
    }
}
