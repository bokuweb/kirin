//! Repeated context maintenance across real engine invocations and disk reopen.
use async_trait::async_trait;
use kirin_core::*;
use kirin_store::FileStore;
use proptest::prelude::*;
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

const GOAL: &str = "CONTEXT_HISTORY_GOAL";

#[derive(Clone, Debug)]
enum Command {
    Run {
        calls: u8,
        write: bool,
        offline_summary: bool,
    },
    Reopen,
}
fn commands() -> impl Strategy<Value = Vec<Command>> {
    prop::collection::vec(
        prop_oneof![
            4 => (1u8..5, any::<bool>(), any::<bool>()).prop_map(
                |(calls, write, offline_summary)| Command::Run { calls, write, offline_summary }
            ),
            1 => Just(Command::Reopen),
        ],
        1..17,
    )
}

#[derive(Default)]
struct Tools {
    value: Mutex<u64>,
    trace: Mutex<Vec<(String, serde_json::Value)>>,
}
#[async_trait]
impl Toolbox for Tools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut write = ToolSpec::try_read("write", json!({"type":"object"}))?.into_data();
        write.policy = ToolPolicy::Mutation {
            approval: false,
            verification: Verification::try_new(VerificationData {
                tool: "inspect".into(),
                arguments: json!({}),
                expected: BTreeMap::from([("/value".into(), json!({"$args":"/value"}))]),
            })?,
        };
        Ok(vec![
            ToolSpec::try_read("read", json!({"type":"object"}))?,
            ToolSpec::try_read("inspect", json!({"type":"object"}))?,
            ToolSpec::try_new(write)?,
        ])
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.trace
            .lock()
            .unwrap()
            .push((call.name.clone(), call.arguments.clone()));
        if call.name == "read" {
            return Ok(ToolResult::text("文😀 plain evidence ".repeat(80)));
        }
        let mut value = self.value.lock().unwrap();
        if call.name == "write" {
            *value = call.arguments["value"].as_u64().unwrap();
        }
        ToolResult::try_new(ToolResultData {
            structured_content: Some(json!({"value":*value,"blob":"CANONICAL_ONLY"})),
            model_text: Some(format!("Observed value: {value}")),
            ..ToolResult::text("host evidence").into_data()
        })
    }
}

struct ModelScript {
    run: usize,
    calls: u8,
    write: bool,
    offline_summary: bool,
    next: AtomicUsize,
    summaries: AtomicUsize,
}
#[async_trait]
impl Model for ModelScript {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        if request.system.starts_with("Summarize conversation") {
            self.summaries.fetch_add(1, Ordering::SeqCst);
            let data = serde_json::to_string(&request.messages)?;
            assert!(!data.contains("CANONICAL_ONLY"));
            assert!(data.contains(GOAL), "summary lost the session goal");
            if self.offline_summary {
                return Err(Error::Adapter("summary unavailable".into()));
            }
            return ModelResponse::try_new(ModelResponseData {
                text: format!("{GOAL}; consult external state for fresh evidence."),
                ..Default::default()
            });
        }
        assert_settled_pairs(&request.messages);
        assert!(serde_json::to_string(&request.messages)?.contains(GOAL));
        let next = self.next.fetch_add(1, Ordering::SeqCst);
        if next < usize::from(self.calls) {
            let arguments = if self.write {
                json!({"value":self.run * 10 + next + 1})
            } else {
                json!({"run":self.run,"step":next})
            };
            ModelResponse::try_new(ModelResponseData {
                calls: vec![ToolCall::try_call(
                    &format!("run-{}-call-{next}", self.run),
                    if self.write { "write" } else { "read" },
                    arguments,
                )?],
                ..Default::default()
            })
        } else {
            ModelResponse::try_new(ModelResponseData {
                text: format!("Finished run {}", self.run),
                ..Default::default()
            })
        }
    }
}

// Independent pair oracle: no production validator or compaction helper is used.
fn assert_settled_pairs(messages: &[Message]) {
    let mut pending = BTreeMap::new();
    for message in messages {
        match message.as_ref() {
            MessageData::Assistant { calls, .. } => {
                assert!(pending.is_empty(), "assistant overtook an unsettled batch");
                for call in calls {
                    assert!(pending.insert(&call.id, &call.name).is_none());
                }
            }
            MessageData::Tool { call_id, .. } => {
                assert!(
                    pending.remove(call_id).is_some(),
                    "orphan or duplicate result"
                );
            }
            _ => assert!(pending.is_empty(), "message split a tool batch"),
        }
    }
    assert!(pending.is_empty(), "unfinished batch");
}

#[derive(Default)]
struct Observations {
    pruned: AtomicUsize,
}
impl CheckpointObserver for Observations {
    fn observe(&self, checkpoint: &Checkpoint) {
        if checkpoint.messages.iter().any(|message| {
            matches!(
                message.as_ref(),
                MessageData::Tool { result, .. }
                    if result.text_content().contains("older read result omitted")
            )
        }) {
            self.pruned.fetch_add(1, Ordering::SeqCst);
        }
    }
}

async fn exercise(commands: Vec<Command>) {
    let directory = tempfile::tempdir().unwrap();
    let mut store = FileStore::try_new(directory.path()).unwrap();
    let scope = Scope::try_new(ScopeData {
        principal: "user".into(),
        tenant: "team".into(),
        session: "context-history".into(),
    })
    .unwrap();
    let key = scope.key().unwrap();
    let tools = Tools::default();
    let observed = Observations::default();
    // Independent state: requested dispatches and the last externally written value.
    let mut trace = vec![];
    let mut value = 0u64;
    let mut runs = 0usize;
    let mut previous_revision = 0u64;
    let mut saved = None;
    let mut compactions = 0u32;
    let mut failed_summaries = 0usize;
    let prefix = [
        Command::Run {
            calls: 4,
            write: false,
            offline_summary: false,
        },
        Command::Run {
            calls: 4,
            write: true,
            offline_summary: true,
        },
        Command::Reopen,
    ];
    for (index, command) in prefix.into_iter().chain(commands).enumerate() {
        match &command {
            Command::Reopen => {
                drop(store);
                store = FileStore::try_new(directory.path()).unwrap();
                let loaded = store.load(&key).await.unwrap().unwrap();
                assert_eq!(
                    serde_json::to_value(&loaded).unwrap(),
                    saved.clone().unwrap(),
                    "step {index}: {command:?}"
                );
                assert_eq!(loaded.revision, previous_revision);
            }
            Command::Run {
                calls,
                write,
                offline_summary,
            } => {
                runs += 1;
                let model = ModelScript {
                    run: runs,
                    calls: *calls,
                    write: *write,
                    offline_summary: *offline_summary,
                    next: AtomicUsize::new(0),
                    summaries: AtomicUsize::new(0),
                };
                let engine = Engine::try_new_observed(
                    EngineOptions {
                        model: &model,
                        tools: &tools,
                        store: &store,
                        skills: None,
                        events: &NoEvents,
                        system: "Assist with the session goal.".into(),
                        budget: Budget::try_new(BudgetData {
                            history_messages: 8,
                            prune_threshold: 200,
                            prune_head: 50,
                            prune_tail: 20,
                            prune_min_reclaim: 100,
                            ..Default::default()
                        })
                        .unwrap(),
                    },
                    &observed,
                )
                .unwrap();
                let result = engine
                    .run(
                        RunInput::try_prompt(scope.clone(), format!("{GOAL}; run {runs}")).unwrap(),
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    result.termination,
                    Termination::FinalResponse,
                    "step {index}: {command:?}"
                );
                assert_eq!(model.next.load(Ordering::SeqCst), usize::from(*calls) + 1);
                compactions += result.progress.compactions;
                if *offline_summary {
                    failed_summaries += model.summaries.load(Ordering::SeqCst);
                }
                for next in 0..usize::from(*calls) {
                    if *write {
                        value = (runs * 10 + next + 1) as u64;
                        trace.push(("write".into(), json!({"value":value})));
                        trace.push(("inspect".into(), json!({})));
                    } else {
                        trace.push(("read".into(), json!({"run":runs,"step":next})));
                    }
                }
                let checkpoint = store.load(&key).await.unwrap().unwrap();
                assert!(checkpoint.revision > previous_revision);
                assert!(checkpoint.pending.is_empty());
                assert!(checkpoint.verifications.is_empty());
                assert_settled_pairs(&checkpoint.messages);
                let actual = serde_json::to_value(&checkpoint).unwrap();
                // The latest immutable revision must agree with the published head.
                let revision = store
                    .load_revision(&key, checkpoint.revision)
                    .await
                    .unwrap();
                assert_eq!(serde_json::to_value(revision).unwrap(), actual);
                previous_revision = checkpoint.revision;
                saved = Some(actual);
            }
        }
        assert_eq!(
            *tools.trace.lock().unwrap(),
            trace,
            "step {index}: {command:?}"
        );
        assert_eq!(
            *tools.value.lock().unwrap(),
            value,
            "step {index}: {command:?}"
        );
    }
    assert!(
        compactions >= 2,
        "history did not exercise repeated compaction"
    );
    assert!(failed_summaries > 0, "fallback path was not exercised");
    assert!(
        observed.pruned.load(Ordering::SeqCst) > 0,
        "pruning was not exercised"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn context_maintenance_preserves_execution_across_disk_reopen(commands in commands()) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(exercise(commands));
    }
}
