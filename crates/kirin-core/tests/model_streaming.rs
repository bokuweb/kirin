use async_trait::async_trait;
use kirin_core::*;
use kirin_store::MemoryStore;
use proptest::prelude::*;
use serde_json::json;
use std::{collections::VecDeque, sync::Mutex};
use tokio_util::sync::CancellationToken;

enum Reply {
    Text(String),
    Reasoning(String),
    Redacted(String),
    Blank,
    Tool(String),
    Fail,
    Retry,
    Wait,
}
struct Script(Mutex<VecDeque<Reply>>);
#[async_trait]
impl Model for Script {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        panic!("the engine must use the streaming entry point")
    }
    async fn complete_streaming(
        &self,
        _: ModelRequest,
        _: CancellationToken,
        observer: &dyn ModelObserver,
    ) -> Result<ModelResponse> {
        let reply = self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .expect("script exhausted");
        match reply {
            Reply::Reasoning(text) => {
                observer.emit(ModelDelta::try_new(ModelDeltaData::Reasoning {
                    text: text.clone(),
                })?);
                settle(ModelResponseData {
                    reasoning: Some(ModelReasoning::try_new(ModelReasoningData { text })?),
                    ..Default::default()
                })
            }
            Reply::Redacted(data) => ModelResponse::try_new(ModelResponseData {
                replay: Some(AssistantReplay::try_new(AssistantReplayData {
                    format: "messages-v1".into(),
                    model: "test".into(),
                    blocks: vec![ReplayBlockData::RedactedReasoning { data }],
                })?),
                ..Default::default()
            }),
            Reply::Blank => Ok(ModelResponse::default()),
            Reply::Text(text) => {
                let thought = format!("reason-{text}");
                observer.emit(ModelDelta::try_new(ModelDeltaData::Reasoning {
                    text: thought.clone(),
                })?);
                observer.emit(ModelDelta::try_new(ModelDeltaData::Text {
                    text: text.clone(),
                })?);
                settle(ModelResponseData {
                    text,
                    reasoning: Some(ModelReasoning::try_new(ModelReasoningData {
                        text: thought,
                    })?),
                    ..Default::default()
                })
            }
            Reply::Tool(id) => {
                let thought = format!("reason-{id}");
                observer.emit(ModelDelta::try_new(ModelDeltaData::Reasoning {
                    text: thought.clone(),
                })?);
                observer.emit(ModelDelta::try_new(ModelDeltaData::ToolCall {
                    index: 0,
                    id: Some(id.clone()),
                    name: Some("read".into()),
                    arguments: "{}".into(),
                })?);
                settle(ModelResponseData {
                    calls: vec![ToolCall::try_call(&id, "read", json!({}))?],
                    reasoning: Some(ModelReasoning::try_new(ModelReasoningData {
                        text: thought,
                    })?),
                    ..Default::default()
                })
            }
            failure => {
                observer.emit(ModelDelta::try_new(ModelDeltaData::Reasoning {
                    text: "UNCOMMITTED".into(),
                })?);
                observer.emit(ModelDelta::try_new(ModelDeltaData::Text {
                    text: "UNCOMMITTED".into(),
                })?);
                observer.emit(ModelDelta::try_new(ModelDeltaData::ToolCall {
                    index: 0,
                    id: Some("uncommitted".into()),
                    name: Some("read".into()),
                    arguments: "{".into(),
                })?);
                match failure {
                    Reply::Retry => Err(Error::Transient),
                    Reply::Fail => Err(Error::Adapter("broken stream".into())),
                    Reply::Wait => std::future::pending().await,
                    _ => unreachable!(),
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Completion {
    Answer,
    Reasoning,
    Redacted,
    BlankThenAnswer,
}

#[tokio::test]
async fn reasoning_completion_preserves_pending_task_guard_and_no_progress_bound() {
    let store = MemoryStore::default();
    let scope = scope();
    let key = scope.key().unwrap();
    let task = TaskState::try_new(TaskStateData {
        goal: "unfinished work".into(),
        steps: vec![
            TaskStep::try_new(TaskStepData {
                description: "still pending".into(),
                status: StepStatus::Pending,
            })
            .unwrap(),
        ],
    })
    .unwrap();
    store
        .save(
            &key,
            0,
            &Checkpoint::try_new(CheckpointData {
                task: Some(task),
                ..Default::default()
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let model = Script(Mutex::new(
        vec![
            Reply::Reasoning("private-1".into()),
            Reply::Reasoning("private-2".into()),
            Reply::Text("partial".into()),
        ]
        .into(),
    ));
    let tools = Reads::default();
    let engine = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        system: "system".into(),
        budget: Budget::default(),
    })
    .unwrap();
    let result = engine
        .run(
            RunInput::try_prompt(scope, "continue").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::NoProgress);
    assert!(!result.task.as_ref().unwrap().complete());
    assert_eq!(result.progress.model_turns, 2); // Work attempts exclude partial-result finalization.
    assert!(model.0.lock().unwrap().is_empty());
    assert_eq!(result.output, "partial");
    assert!(tools.0.lock().unwrap().is_empty());
    let cp = store.load(&key).await.unwrap().unwrap();
    let saved: Vec<_> = cp
        .messages
        .iter()
        .filter_map(|message| match message.as_ref() {
            MessageData::Assistant {
                text,
                reasoning: Some(reasoning),
                ..
            } if text.is_empty() => Some(reasoning.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(saved, ["private-1", "private-2"]);
    assert_eq!(cp.messages.iter().filter(|message|matches!(message.as_ref(),MessageData::User {text} if text.starts_with("Work remains incomplete"))).count(),2);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn completed_content_histories_preserve_empty_answers_and_native_replay(
        commands in prop::collection::vec(prop_oneof![
            Just(Completion::Answer), Just(Completion::Reasoning),
            Just(Completion::Redacted), Just(Completion::BlankThenAnswer),
        ], 1..17)
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap();
        runtime.block_on(async {
            let store = MemoryStore::default();
            let tools = Reads::default();
            let scope = scope();
            let key = scope.key().unwrap();
            let mut expected = Vec::new();
            let mut previous = None;
            for (step, command) in commands.iter().enumerate() {
                let text = format!("content-{step}");
                let prompt = format!("prompt-{step}");
                let replies = match command {
                    Completion::Answer => vec![Reply::Text(text.clone())],
                    Completion::Reasoning => vec![Reply::Reasoning(text.clone())],
                    Completion::Redacted => vec![Reply::Redacted(text.clone())],
                    Completion::BlankThenAnswer => vec![Reply::Blank,Reply::Text(text.clone())],
                };
                let model = Script(Mutex::new(replies.into()));
                let engine = Engine::try_new(EngineOptions {model:&model,tools:&tools,store:&store,skills:None,events:&NoEvents,system:"system".into(),budget:Budget::try_new(BudgetData {history_messages:1000,..Default::default()}).unwrap()}).unwrap();
                let result = engine.run(RunInput::try_prompt(scope.clone(), &prompt).unwrap(),CancellationToken::new()).await.unwrap();
                let answer = if matches!(command,Completion::Answer|Completion::BlankThenAnswer) {text.clone()} else {String::new()};
                assert_eq!(result.termination,Termination::FinalResponse,"step {step}: {command:?}");
                assert_eq!(result.output,answer);
                assert_eq!(result.progress.model_turns,if matches!(command,Completion::BlankThenAnswer) {2} else {1});
                assert_eq!((result.progress.retries,result.progress.tool_calls),(0,0));
                assert!(model.0.lock().unwrap().is_empty());
                expected.extend([("user".into(),prompt),("assistant".into(),answer)]);
                match command {
                    Completion::Redacted => expected.push(("redacted".into(),text)),
                    _ => {
                        let reasoning = if matches!(command,Completion::Reasoning) {text} else {format!("reason-{text}")};
                        expected.extend([("reasoning".into(),reasoning.clone()),("signature".into(),format!("sig-{reasoning}")),("redacted".into(),format!("opaque-{reasoning}"))]);
                    }
                }
                let cp = store.load(&key).await.unwrap().unwrap();
                let restored:Checkpoint = serde_json::from_slice(&serde_json::to_vec(&cp).unwrap()).unwrap();
                assert_eq!(projection(&restored),expected,"step {step}: {command:?}");
                assert!(cp.pending.is_empty() && cp.verifications.is_empty());
                assert!(tools.0.lock().unwrap().is_empty());
                if let Some((revision,ref old)) = previous {
                    assert_eq!(projection(&store.load_revision(&key,revision).await.unwrap()),*old);
                    assert!(cp.revision > revision);
                }
                previous = Some((cp.revision,expected.clone()));
            }
        });
    }
}
fn settle(mut data: ModelResponseData) -> Result<ModelResponse> {
    let thought = data
        .reasoning
        .as_ref()
        .expect("scripted reasoning")
        .text
        .clone();
    let mut blocks = vec![
        ReplayBlockData::Reasoning {
            text: thought.clone(),
            signature: Some(format!("sig-{thought}")),
        },
        ReplayBlockData::RedactedReasoning {
            data: format!("opaque-{thought}"),
        },
    ];
    if !data.text.is_empty() {
        blocks.push(ReplayBlockData::Text {
            text: data.text.clone(),
        });
    }
    blocks.extend(
        data.calls
            .iter()
            .cloned()
            .map(|call| ReplayBlockData::ToolCall { call }),
    );
    data.replay = Some(AssistantReplay::try_new(AssistantReplayData {
        format: "messages-v1".into(),
        model: "test".into(),
        blocks,
    })?);
    ModelResponse::try_new(data)
}
#[derive(Default)]
struct Reads(Mutex<Vec<String>>);
#[async_trait]
impl Toolbox for Reads {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![ToolSpec::try_read("read", json!({"type":"object"}))?])
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.0.lock().unwrap().push(call.id.clone());
        Ok(ToolResult::text("ok"))
    }
}
struct Events {
    events: Mutex<Vec<Event>>,
    cancel_on_delta: Option<CancellationToken>,
}
impl EventSink for Events {
    fn emit(&self, event: Event) {
        if event.model_delta.is_some()
            && let Some(cancel) = &self.cancel_on_delta
        {
            cancel.cancel();
        }
        self.events.lock().unwrap().push(event);
    }
}
fn scope() -> Scope {
    Scope::try_new(ScopeData {
        principal: "u".into(),
        tenant: "t".into(),
        session: "stream-history".into(),
    })
    .unwrap()
}
fn projection(checkpoint: &Checkpoint) -> Vec<(String, String)> {
    checkpoint
        .messages
        .iter()
        .flat_map(|message| match message.as_ref() {
            MessageData::User { text } => vec![("user".into(), text.clone())],
            MessageData::Assistant {
                text,
                calls,
                reasoning,
                replay,
            } => {
                let mut parts = vec![("assistant".into(), text.clone())];
                if let Some(r) = reasoning {
                    parts.push(("reasoning".into(), r.text.clone()));
                }
                if let Some(replay) = replay {
                    for block in &replay.blocks {
                        match block {
                            ReplayBlockData::Reasoning {
                                signature: Some(signature),
                                ..
                            } => parts.push(("signature".into(), signature.clone())),
                            ReplayBlockData::RedactedReasoning { data } => {
                                parts.push(("redacted".into(), data.clone()))
                            }
                            _ => {}
                        }
                    }
                }
                parts.extend(calls.iter().map(|call| ("call".into(), call.id.clone())));
                parts
            }
            MessageData::Tool { call_id, .. } => vec![("tool".into(), call_id.clone())],
            MessageData::Context { .. } => panic!("short histories must not be compacted"),
            MessageData::SkillCatalog { .. } => panic!("this fixture has no skill source"),
            MessageData::ToolContext { .. } => {
                panic!("this fixture has no additional tool contexts")
            }
        })
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn retry_failure_cancellation_and_resume_histories(commands in prop::collection::vec(0u8..8, 1..17)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap();
        runtime.block_on(async {
            let store = MemoryStore::default();
            let tools = Reads::default();
            let scope = scope();
            let key = scope.key().unwrap();
            let mut expected = Vec::new();
            let mut executed = Vec::new();
            let mut revision = 0;
            let mut previous:Option<(u64,Vec<(String,String)>)> = None;
            for (step, command) in commands.into_iter().enumerate() {
                if command == 5 {
                    // Invalid wire reasoning/deltas are rejected before any run or persistence.
                    assert!(serde_json::from_value::<ModelReasoning>(json!({"text":""})).is_err());
                    assert!(serde_json::from_value::<ModelDelta>(json!({"type":"tool_call","index":128,"arguments":"{}"})).is_err());
                    assert_eq!(store.load(&key).await.unwrap().map_or(0, |cp| cp.revision), revision);
                    assert_eq!(*tools.0.lock().unwrap(), executed);
                    continue;
                }
                let prompt = format!("prompt-{step}");
                let answer = format!("answer-{step}");
                let id = format!("call-{step}");
                let token = CancellationToken::new();
                let replies = match command {
                    0 => vec![Reply::Text(answer.clone())],
                    1 => vec![Reply::Retry, Reply::Text(answer.clone())],
                    2 => vec![Reply::Fail],
                    3 => vec![Reply::Tool(id.clone()), Reply::Text(answer.clone())],
                    4 => vec![Reply::Wait],
                    6 => vec![Reply::Text("UNCOMMITTED".into())],
                    7 => vec![Reply::Retry, Reply::Retry, Reply::Retry],
                    _ => unreachable!(),
                };
                let model = Script(Mutex::new(replies.into()));
                let events = Events {events:Mutex::new(vec![]),cancel_on_delta:matches!(command,4|6).then(||token.clone())};
                let engine = Engine::try_new(EngineOptions { model:&model, tools:&tools, store:&store, skills:None, events:&events, system:"system".into(), budget:Budget::try_new(BudgetData {history_messages:1000, ..Default::default()}).unwrap() }).unwrap();
                let result = engine.run(RunInput::try_prompt(scope.clone(), &prompt).unwrap(),token).await.unwrap();
                expected.push(("user".into(),prompt));
                if command==3 {
                    expected.extend([("assistant".into(),String::new()),("reasoning".into(),format!("reason-{id}")),("signature".into(),format!("sig-reason-{id}")),("redacted".into(),format!("opaque-reason-{id}")),("call".into(),id.clone()),("tool".into(),id.clone())]);
                    executed.push(id);
                }
                let (termination, final_text) = match command {
                    2|7 => (Termination::FatalError,"Execution stopped after an adapter failure. Resume from the saved checkpoint.".to_string()),
                    4|6 => (Termination::Cancelled,"Execution cancelled. Any dispatched mutation remains subject to verification.".to_string()),
                    _ => (Termination::FinalResponse,answer),
                };
                expected.push(("assistant".into(),final_text.clone()));
                if termination==Termination::FinalResponse { expected.extend([("reasoning".into(),format!("reason-{final_text}")),("signature".into(),format!("sig-reason-{final_text}")),("redacted".into(),format!("opaque-reason-{final_text}"))]); }
                assert_eq!(result.termination,termination);
                assert_eq!(result.output,final_text);
                assert_eq!(result.progress.retries,if command==7 {2} else {u32::from(command==1)});
                let cp = store.load(&key).await.unwrap().unwrap();
                assert!(cp.revision>revision);
                revision=cp.revision;
                // Exercise the validated serialization boundary as well as CAS-backed storage.
                let restored:Checkpoint = serde_json::from_slice(&serde_json::to_vec(&cp).unwrap()).unwrap();
                assert_eq!(projection(&restored),expected);
                assert!(cp.pending.is_empty());
                assert!(cp.verifications.is_empty());
                assert_eq!(*tools.0.lock().unwrap(),executed);
                let lifecycle:Vec<_> = events.events.lock().unwrap().iter().filter(|e|e.kind.starts_with("model_attempt_")).map(|e|(e.kind.clone(),e.model_attempt.unwrap())).collect();
                let expected_lifecycle = match command {
                    1 => vec![("model_attempt_started",0),("model_attempt_failed",0),("model_attempt_started",1),("model_attempt_completed",1)],
                    2 => vec![("model_attempt_started",0),("model_attempt_failed",0)],
                    3 => vec![("model_attempt_started",0),("model_attempt_completed",0),("model_attempt_started",0),("model_attempt_completed",0)],
                    4|6 => vec![("model_attempt_started",0),("model_attempt_cancelled",0)],
                    7 => vec![("model_attempt_started",0),("model_attempt_failed",0),("model_attempt_started",1),("model_attempt_failed",1),("model_attempt_started",2),("model_attempt_failed",2)],
                    _ => vec![("model_attempt_started",0),("model_attempt_completed",0)],
                };
                assert_eq!(lifecycle,expected_lifecycle.into_iter().map(|(k,a)|(k.to_string(),a)).collect::<Vec<_>>());
                let mut active=None;
                for event in events.events.lock().unwrap().iter() {
                    let identity=(event.revision,event.model_turns,event.model_attempt);
                    match event.kind.as_str() {
                        "model_attempt_started" => { assert!(active.is_none()); active=Some(identity); },
                        "model_delta" => { assert!(event.model_delta.is_some()); assert_eq!(active,Some(identity)); },
                        "model_attempt_completed"|"model_attempt_failed"|"model_attempt_cancelled" => assert_eq!(active.take(),Some(identity)),
                        "tool_started" => assert!(active.is_none(),"previews cannot schedule a tool"),
                        _=>{},
                    }
                }
                assert!(active.is_none());
                // Old committed revisions stay immutable after subsequent runs.
                if let Some((old_revision, old_messages)) = previous {
                    let historical = store.load_revision(&key,old_revision).await.unwrap();
                    assert_eq!(projection(&historical),old_messages);
                }
                previous=Some((revision,expected.clone()));
            }
        });
    }
}
