use async_trait::async_trait;
use kirin_core::*;
use kirin_store::MemoryStore;
use serde_json::json;
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct Skills {
    refreshes: AtomicUsize,
    loads: AtomicUsize,
    references: AtomicUsize,
    block: usize,
    started: Notify,
    dropped: AtomicUsize,
}
impl Skills {
    fn new(block: usize) -> Self {
        Self {
            refreshes: 0.into(),
            loads: 0.into(),
            references: 0.into(),
            block,
            started: Notify::new(),
            dropped: 0.into(),
        }
    }
    fn info(&self) -> SkillInfo {
        SkillInfo::try_new(SkillInfoData {
            name: "research".into(),
            description: "Research".into(),
            digest: digest("body"),
            model_invocable: true,
            user_invocable: true,
        })
        .unwrap()
    }
    async fn gate(&self, point: usize) {
        if self.block == point {
            struct Dropped<'a>(&'a AtomicUsize);
            impl Drop for Dropped<'_> {
                fn drop(&mut self) {
                    self.0.fetch_add(1, Ordering::SeqCst);
                }
            }
            let _dropped = Dropped(&self.dropped);
            self.started.notify_one();
            std::future::pending::<()>().await;
        }
    }
}
#[async_trait]
impl SkillSource for Skills {
    fn refresh(&self) -> Result<()> {
        panic!("engine must use async refresh")
    }
    fn catalog(&self) -> Vec<SkillInfo> {
        vec![self.info()]
    }
    fn activate(&self, _: &str) -> Result<ActiveSkill> {
        panic!("engine must use async activation")
    }
    fn reference(&self, _: &str, _: &str) -> Result<String> {
        panic!("engine must use async reference")
    }
    async fn refresh_async(&self, _: CancellationToken) -> Result<()> {
        let n = self.refreshes.fetch_add(1, Ordering::SeqCst);
        self.gate(if n == 0 { 1 } else { 2 }).await;
        if n >= 2 {
            self.gate(5).await;
        }
        Ok(())
    }
    async fn activate_for_async(
        &self,
        name: &str,
        origin: SkillOrigin,
        _: CancellationToken,
    ) -> Result<ActiveSkill> {
        assert_eq!(name, "research");
        assert!(self.info().permits(origin));
        self.loads.fetch_add(1, Ordering::SeqCst);
        self.gate(3).await;
        ActiveSkill::try_new(ActiveSkillData {
            resource_directory: None,
            info: self.info(),
            instructions: "ASYNC_BODY".into(),
            allowed_tools: vec![],
            references: vec!["references/a.md".into()],
        })
    }
    async fn reference_at_async(
        &self,
        name: &str,
        path: &str,
        expected: &str,
        _: CancellationToken,
    ) -> Result<String> {
        assert_eq!(
            (name, path, expected),
            ("research", "references/a.md", self.info().digest.as_str())
        );
        self.references.fetch_add(1, Ordering::SeqCst);
        self.gate(4).await;
        Ok("ASYNC_REFERENCE".into())
    }
}
struct ModelScript {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Mutex<Vec<ModelRequest>>,
}
#[async_trait]
impl Model for ModelScript {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        self.requests.lock().unwrap().push(request);
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .ok_or(Error::Transient)
    }
}
struct Tools;
#[async_trait]
impl Toolbox for Tools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        panic!("no external tools")
    }
}
fn input() -> RunInput {
    RunInput::try_prompt(
        Scope::try_new(ScopeData {
            principal: "user".into(),
            tenant: "team".into(),
            session: "async-skills".into(),
        })
        .unwrap(),
        "research",
    )
    .unwrap()
}
fn model() -> ModelScript {
    let mut responses = vec![];
    for (id, name, arguments) in [
        ("activate", "activate_skill", json!({"name":"research"})),
        (
            "reference",
            "load_skill_reference",
            json!({"skill":"research","path":"references/a.md"}),
        ),
    ] {
        responses.push(
            ModelResponse::try_new(ModelResponseData {
                calls: vec![ToolCall::try_call(id, name, arguments).unwrap()],
                ..Default::default()
            })
            .unwrap(),
        );
    }
    responses.push(
        ModelResponse::try_new(ModelResponseData {
            text: "done".into(),
            ..Default::default()
        })
        .unwrap(),
    );
    ModelScript {
        responses: Mutex::new(responses.into()),
        requests: Mutex::new(vec![]),
    }
}
fn engine<'a>(
    skills: &'a Skills,
    model: &'a ModelScript,
    store: &'a MemoryStore,
    short: bool,
) -> Engine<'a> {
    let budget = if short {
        Budget::try_new(BudgetData {
            wall_time_ms: 100,
            finalization_ms: 0,
            ..Budget::default().into_data()
        })
        .unwrap()
    } else {
        Budget::default()
    };
    Engine::try_new(EngineOptions {
        model,
        tools: &Tools,
        store,
        skills: Some(skills),
        events: &NoEvents,
        budget,
        system: "Help".into(),
    })
    .unwrap()
}
#[tokio::test]
async fn engine_awaits_async_refresh_activation_and_references() {
    let skills = Skills::new(0);
    let model = model();
    let store = MemoryStore::default();
    let result = engine(&skills, &model, &store, false)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert!(skills.refreshes.load(Ordering::SeqCst) >= 4);
    assert_eq!(skills.references.load(Ordering::SeqCst), 1);
    let requests = model.requests.lock().unwrap();
    assert!(!requests[0].system.contains("ASYNC_BODY"));
    assert!(requests[1].system.contains("ASYNC_BODY"));
    assert!(
        serde_json::to_string(&requests[2].messages)
            .unwrap()
            .contains("ASYNC_REFERENCE")
    );
}
#[tokio::test]
async fn async_skill_cancellation_is_observed_at_each_engine_boundary() {
    for point in 1..=4 {
        let skills = Skills::new(point);
        let model = model();
        let store = MemoryStore::default();
        let e = engine(&skills, &model, &store, false);
        let cancel = CancellationToken::new();
        let future = e.run(input(), cancel.clone());
        tokio::pin!(future);
        tokio::select! { result = &mut future => panic!("unexpected completion: {result:?}"), _ = skills.started.notified() => {} }
        cancel.cancel();
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), future)
            .await
            .unwrap();
        if point == 1 {
            assert!(matches!(result, Err(Error::Cancelled)));
        } else {
            assert_eq!(result.unwrap().termination, Termination::Cancelled);
        }
        assert_eq!(skills.dropped.load(Ordering::SeqCst), 1);
        if point == 1 {
            assert!(
                store
                    .load(&input().scope.key().unwrap())
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }
}
#[tokio::test]
async fn async_skill_waits_obey_wall_time_and_initial_timeout_does_not_touch_store() {
    for point in 1..=4 {
        let skills = Skills::new(point);
        let model = model();
        let store = MemoryStore::default();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            engine(&skills, &model, &store, true).run(input(), CancellationToken::new()),
        )
        .await
        .unwrap();
        if point == 1 {
            assert!(matches!(result, Err(Error::Transient)));
            assert!(
                store
                    .load(&input().scope.key().unwrap())
                    .await
                    .unwrap()
                    .is_none()
            );
        } else {
            assert_eq!(result.unwrap().termination, Termination::BudgetExhausted);
        }
        assert_eq!(skills.dropped.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn finalization_skill_waits_use_the_reserved_deadline_and_still_commit_on_interruption() {
    for cancel_wait in [false, true] {
        let skills = Skills::new(5);
        let model = model();
        let store = MemoryStore::default();
        let e = Engine::try_new(EngineOptions {
            model: &model,
            tools: &Tools,
            store: &store,
            skills: Some(&skills),
            events: &NoEvents,
            budget: Budget::try_new(BudgetData {
                model_turns: 1,
                wall_time_ms: 200,
                finalization_ms: 100,
                ..Budget::default().into_data()
            })
            .unwrap(),
            system: "Help".into(),
        })
        .unwrap();
        let cancel = CancellationToken::new();
        let future = e.run(input(), cancel.clone());
        tokio::pin!(future);
        tokio::select! { result = &mut future => panic!("unexpected completion: {result:?}"), _ = skills.started.notified() => {} }
        if cancel_wait {
            cancel.cancel();
        }
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), future)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.termination, Termination::BudgetExhausted);
        assert_eq!(model.requests.lock().unwrap().len(), 1);
        assert_eq!(skills.dropped.load(Ordering::SeqCst), 1);
        let checkpoint = store
            .load(&input().scope.key().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert!(checkpoint.pending.is_empty());
        assert!(checkpoint.active_skills.contains_key("research"));
    }
}
