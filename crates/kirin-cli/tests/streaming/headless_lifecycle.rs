use super::*;
use std::{collections::VecDeque, sync::Mutex};
use tokio::io::AsyncReadExt;

struct Attempt {
    samples: Vec<Value>,
    retry: bool,
    call: bool,
}
struct Script(Mutex<VecDeque<Attempt>>);
#[async_trait]
impl Model for Script {
    async fn complete(&self, r: ModelRequest, c: CancellationToken) -> Result<ModelResponse> {
        self.complete_streaming(r, c, &NoModelObserver).await
    }
    async fn complete_streaming(
        &self,
        _: ModelRequest,
        _: CancellationToken,
        o: &dyn ModelObserver,
    ) -> Result<ModelResponse> {
        let attempt = self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .expect("script exhausted");
        for sample in attempt.samples {
            o.emit(serde_json::from_value(sample)?);
        }
        o.emit(ModelDelta::try_new(ModelDeltaData::Text {
            text: "PREVIEW".into(),
        })?);
        if attempt.retry {
            return Err(Error::Transient);
        }
        ModelResponse::try_new(ModelResponseData {
            text: if attempt.call { "calling" } else { "answer" }.into(),
            calls: if attempt.call {
                vec![ToolCall::try_call("read-1", "missing", json!({}))?]
            } else {
                vec![]
            },
            ..Default::default()
        })
    }
}
fn sample(input: u64, output: u64) -> Value {
    json!({"type":"usage","input_tokens":input,"output_tokens":output})
}
async fn collect(runtime: &Runtime, session: &str) -> Vec<Value> {
    let (writer, mut reader) = tokio::io::duplex(65536);
    let read = tokio::spawn(async move {
        let mut b = vec![];
        reader.read_to_end(&mut b).await.unwrap();
        b
    });
    assert_eq!(
        runtime
            .invoke_headless_json(input(session), CancellationToken::new(), writer)
            .await
            .unwrap(),
        Termination::FinalResponse
    );
    let bytes = read.await.unwrap();
    String::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}
fn phases(records: &[Value]) -> Vec<&Value> {
    records
        .iter()
        .filter(|r| r["type"] == "status" && r["phase"] != "checkpoint_committed")
        .collect()
}
#[tokio::test]
async fn headless_lifecycle_counts_retries_once_and_ends_steps_after_tools() {
    let model = Arc::new(Script(Mutex::new(VecDeque::from([
        Attempt {
            samples: vec![sample(1, 2), sample(3, 4)],
            retry: true,
            call: false,
        },
        Attempt {
            samples: vec![sample(5, 6)],
            retry: false,
            call: true,
        },
        Attempt {
            samples: vec![sample(7, 8)],
            retry: false,
            call: false,
        },
        Attempt {
            samples: vec![],
            retry: false,
            call: false,
        },
    ]))));
    let store = Arc::new(MemoryStore::default());
    let runtime = runtime(model, store);
    let records = collect(&runtime, "lifecycle").await;
    assert_eq!(
        phases(&records),
        vec![
            &json!({"type":"status","phase":"turn_start","turn":1}),
            &json!({"type":"status","phase":"step_start","turn":1,"step":1}),
            &json!({"type":"status","phase":"step_end","turn":1,"step":1,"usage":{"inputTokens":8,"outputTokens":10}}),
            &json!({"type":"status","phase":"step_start","turn":1,"step":2}),
            &json!({"type":"status","phase":"step_end","turn":1,"step":2,"usage":{"inputTokens":7,"outputTokens":8}}),
            &json!({"type":"status","phase":"turn_end","turn":1,"reason":"final_response"}),
        ]
    );
    let end = records
        .iter()
        .position(|r| r["phase"] == "step_end")
        .unwrap();
    assert!(
        records
            .iter()
            .position(|r| r["type"] == "tool_result")
            .unwrap()
            < end
    );
    assert!(!serde_json::to_string(&records).unwrap().contains("PREVIEW"));
    let resumed = collect(&runtime, "lifecycle").await;
    assert_eq!(
        phases(&resumed),
        vec![
            &json!({"type":"status","phase":"turn_start","turn":2}),
            &json!({"type":"status","phase":"step_start","turn":2,"step":1}),
            &json!({"type":"status","phase":"step_end","turn":2,"step":1}),
            &json!({"type":"status","phase":"turn_end","turn":2,"reason":"final_response"}),
        ]
    );
}

// Command histories exercise the public runtime, including a failed retry,
// unknown reports, explicit zero, optional buckets, overflow and rejected input.
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(32))]
    #[test]
    fn lifecycle_histories_match_saved_turns_and_complete_usage(
        commands in proptest::collection::vec((0u8..5,0u8..5,0u8..5),1..7)
    ) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let script=Arc::new(Script(Mutex::new(VecDeque::new())));
            let store=Arc::new(MemoryStore::default());
            let runtime=runtime(script.clone(),store.clone());
            let key=Scope::try_new(ScopeData {principal:"alice".into(),tenant:"team".into(),session:"history".into()}).unwrap().key().unwrap();
            let mut turns=0;
            fn report(kind:u8)->Option<Value> {
                match kind {
                    0=>None,
                    1=>Some(sample(0,0)),
                    2=>Some(json!({"type":"usage","input_tokens":3,"output_tokens":2,"total_tokens":5,"cache_read_tokens":1})),
                    3=>Some(sample(u64::MAX,u64::MAX)),
                    _=>Some(sample(7,11)),
                }
            }
            for (command,failed,success) in commands {
                let before=store.load(&key).await.unwrap();
                if command==0 {
                    let mut invalid=input("history"); invalid.prompt=Some(" ".into());
                    assert!(runtime.invoke_headless_json(invalid,CancellationToken::new(),tokio::io::sink()).await.is_err());
                    assert_eq!(store.load(&key).await.unwrap(),before);
                    continue;
                }
                let reports=if command%2==0 {vec![report(failed),report(success)]} else {vec![report(success)]};
                for (index,report) in reports.iter().enumerate() {
                    script.0.lock().unwrap().push_back(Attempt {samples:report.clone().into_iter().collect(),retry:index+1<reports.len(),call:false});
                }
                let records=collect(&runtime,"history").await;
                turns+=1;
                let statuses=phases(&records);
                assert_eq!(statuses.len(),4);
                assert_eq!(statuses[0],&json!({"type":"status","phase":"turn_start","turn":turns}));
                assert_eq!(statuses[1],&json!({"type":"status","phase":"step_start","turn":turns,"step":1}));
                let mut expected=json!({"type":"status","phase":"step_end","turn":turns,"step":1});
                let complete=reports.iter().all(Option::is_some);
                if complete {
                    // u128 oracle sums the finite history, without the engine's incremental accumulator.
                    let input:u128=reports.iter().map(|r|r.as_ref().unwrap()["input_tokens"].as_u64().unwrap() as u128).sum();
                    let output:u128=reports.iter().map(|r|r.as_ref().unwrap()["output_tokens"].as_u64().unwrap() as u128).sum();
                    if input<=u64::MAX as u128 && output<=u64::MAX as u128 {
                        let mut usage=json!({"inputTokens":input as u64,"outputTokens":output as u64});
                        for (wire,key) in [("total_tokens","totalTokens"),("cache_read_tokens","cacheReadTokens")] {
                            if reports.iter().all(|r|r.as_ref().unwrap()[wire].is_u64()) {
                                let sum:u128=reports.iter().map(|r|r.as_ref().unwrap()[wire].as_u64().unwrap() as u128).sum();
                                if sum<=u64::MAX as u128 {usage[key]=json!(sum as u64);}
                            }
                        }
                        expected["usage"]=usage;
                    }
                }
                assert_eq!(statuses[2],&expected);
                assert_eq!(statuses[3],&json!({"type":"status","phase":"turn_end","turn":turns,"reason":"final_response"}));
                let cp=store.load(&key).await.unwrap().unwrap();
                assert_eq!(cp.turn,turns);
                assert_eq!(cp.messages.len(),turns as usize*2);
                assert_eq!(cp.messages.last().unwrap().as_ref(),&MessageData::Assistant {text:"answer".into(),reasoning:None,replay:None,calls:vec![]});
                let roundtrip:Checkpoint=serde_json::from_value(serde_json::to_value(&cp).unwrap()).unwrap();
                assert_eq!(roundtrip,cp);
                if let Some(before)=before { assert_eq!(store.load_revision(&key,before.revision).await.unwrap(),before); }
                assert!(script.0.lock().unwrap().is_empty());
            }
        });
    }
}

#[tokio::test]
async fn exhausted_turn_counter_is_rejected_without_a_model_or_write() {
    let store = Arc::new(MemoryStore::default());
    let key = Scope::try_new(ScopeData {
        principal: "alice".into(),
        tenant: "team".into(),
        session: "exhausted".into(),
    })
    .unwrap()
    .key()
    .unwrap();
    let mut data = Checkpoint::default().into_data();
    data.turn = u64::MAX;
    data.revision = 1;
    let original = Checkpoint::try_new(data).unwrap();
    store.save(&key, 0, &original).await.unwrap();
    let runtime = runtime(Arc::new(Script(Mutex::new(VecDeque::new()))), store.clone());
    assert!(
        runtime
            .invoke_headless_json(
                input("exhausted"),
                CancellationToken::new(),
                tokio::io::sink()
            )
            .await
            .is_err()
    );
    assert_eq!(store.load(&key).await.unwrap(), Some(original));
}

struct CommittedUsage(AtomicUsize);
#[async_trait]
impl Model for CommittedUsage {
    async fn complete(&self, r: ModelRequest, c: CancellationToken) -> Result<ModelResponse> {
        self.complete_streaming(r, c, &NoModelObserver).await
    }
    async fn complete_streaming(
        &self,
        _: ModelRequest,
        _: CancellationToken,
        o: &dyn ModelObserver,
    ) -> Result<ModelResponse> {
        let first = self.0.fetch_add(1, Ordering::SeqCst) == 0;
        let usage = ModelUsage::try_new(ModelUsageData {
            input_tokens: 1,
            output_tokens: 2,
            total_tokens: Some(u64::MAX),
            cache_read_tokens: Some(2),
            cache_write_tokens: Some(1),
            reasoning_tokens: Some(1),
        })?;
        o.emit(ModelDelta::try_usage(if first {
            usage
        } else {
            ModelUsage::try_new(ModelUsageData {
                input_tokens: u64::MAX,
                output_tokens: u64::MAX,
                ..Default::default()
            })?
        })?);
        if first {
            return Err(Error::Transient);
        }
        ModelResponse::try_new(ModelResponseData {
            text: "answer".into(),
            input_tokens: 3,
            output_tokens: 4,
            usage: Some(ModelUsage::try_new(ModelUsageData {
                input_tokens: 3,
                output_tokens: 4,
                total_tokens: Some(1),
                cache_read_tokens: Some(3),
                cache_write_tokens: Some(2),
                reasoning_tokens: None,
            })?),
            ..Default::default()
        })
    }
}
#[tokio::test]
async fn committed_usage_wins_and_optional_overflow_only_omits_its_bucket() {
    let runtime = runtime(
        Arc::new(CommittedUsage(AtomicUsize::new(0))),
        Arc::new(MemoryStore::default()),
    );
    let records = collect(&runtime, "committed-usage").await;
    let step = records.iter().find(|r| r["phase"] == "step_end").unwrap();
    assert_eq!(
        step["usage"],
        json!({"inputTokens":4,"outputTokens":6,"cacheReadTokens":5,"cacheWriteTokens":3})
    );
}
#[tokio::test]
async fn finalization_is_a_separate_step_with_its_own_usage() {
    let model = Arc::new(Script(Mutex::new(VecDeque::from([
        Attempt {
            samples: vec![sample(3, 4)],
            retry: false,
            call: true,
        },
        Attempt {
            samples: vec![sample(5, 6)],
            retry: false,
            call: false,
        },
    ]))));
    let runtime = Runtime::try_new(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::try_new(BudgetData {
                model_turns: 1,
                ..Default::default()
            })
            .unwrap(),
        },
        model,
        Arc::new(McpTools::default()),
        Arc::new(MemoryStore::default()),
        None,
    )
    .unwrap();
    let mut bytes = vec![];
    assert_eq!(
        runtime
            .invoke_headless_json(input("finalization"), CancellationToken::new(), &mut bytes)
            .await
            .unwrap(),
        Termination::BudgetExhausted
    );
    let records: Vec<Value> = String::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let statuses = phases(&records);
    assert_eq!(statuses.len(), 6);
    assert_eq!(
        statuses[2],
        &json!({"type":"status","phase":"step_end","turn":1,"step":1,"usage":{"inputTokens":3,"outputTokens":4}})
    );
    assert_eq!(
        statuses[3],
        &json!({"type":"status","phase":"step_start","turn":1,"step":2})
    );
    assert_eq!(
        statuses[4],
        &json!({"type":"status","phase":"step_end","turn":1,"step":2,"usage":{"inputTokens":5,"outputTokens":6}})
    );
    assert_eq!(statuses[5]["reason"], "budget_exhausted");
    assert_eq!(
        records.last().unwrap(),
        &json!({"type":"final","text":"answer"})
    );
}

#[test]
fn lifecycle_and_response_wire_values_are_validated() {
    for raw in [
        json!({"phase":"turn_start","turn":0}),
        json!({"phase":"step_start","turn":1,"step":0}),
        json!({"phase":"step_end","turn":1,"step":1,"usage":{"inputTokens":-1,"outputTokens":0}}),
    ] {
        assert!(serde_json::from_value::<RunLifecycle>(raw).is_err());
    }
    assert!(serde_json::from_value::<ModelResponse>(json!({"text":"answer","calls":[],"input_tokens":1,"output_tokens":2,"usage":{"inputTokens":2,"outputTokens":2}})).is_err());
    // Pre-counter checkpoints remain readable without rewriting their history.
    let mut old = serde_json::to_value(Checkpoint::default()).unwrap();
    old.as_object_mut().unwrap().remove("turn");
    assert_eq!(serde_json::from_value::<Checkpoint>(old).unwrap().turn, 0);
}
