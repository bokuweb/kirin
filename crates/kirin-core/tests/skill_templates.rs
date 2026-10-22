use async_trait::async_trait;
use kirin_core::*;
use kirin_store::MemoryStore;
use proptest::prelude::*;
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

fn skill(body: &str, directory: Option<&str>) -> Result<ActiveSkill> {
    ActiveSkill::try_new(ActiveSkillData {
        info: SkillInfo::try_new(SkillInfoData {
            display_name: None,
            name: "research".into(),
            description: "Research".into(),
            digest: digest("body"),
            model_invocable: true,
            user_invocable: true,
        })?,
        instructions: body.into(),
        resource_directory: directory.map(str::to_owned),
        allowed_tools: vec![],
        references: vec![],
    })
}
fn scope(session: &str) -> Scope {
    Scope::try_new(ScopeData {
        principal: "user".into(),
        tenant: "team".into(),
        session: session.into(),
    })
    .unwrap()
}

#[test]
fn shared_fixtures_match_the_pinned_hermes_template_contract() {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/hermes_skill_templates.json")).unwrap();
    for case in cases.as_array().unwrap() {
        let active = skill(
            case["content"].as_str().unwrap(),
            case["directory"].as_str(),
        )
        .unwrap();
        assert_eq!(
            active.render_instructions(&scope(case["session"].as_str().unwrap())),
            case["expected"].as_str().unwrap(),
            "{case}"
        );
    }
}

#[test]
fn templates_are_single_pass_literal_and_leave_unavailable_values_intact() {
    let body = "${KIRIN_SKILL_DIR}|${HERMES_SKILL_DIR}|${KIRIN_SESSION_ID}|${HERMES_SESSION_ID}|${HOME}|$ARGUMENTS|!`touch sentinel`|${unfinished";
    let directory = "/skills/${HERMES_SESSION_ID}/日本語 spaces";
    let session = "session-${KIRIN_SKILL_DIR}";
    let active = skill(body, Some(directory)).unwrap();
    assert_eq!(
        active.render_instructions(&scope(session)),
        format!(
            "{directory}|{directory}|{session}|{session}|${{HOME}}|$ARGUMENTS|!`touch sentinel`|${{unfinished"
        )
    );
    assert_eq!(active.instructions, body);
    assert_eq!(
        skill(body, None)
            .unwrap()
            .render_instructions(&scope("run")),
        "${KIRIN_SKILL_DIR}|${HERMES_SKILL_DIR}|run|run|${HOME}|$ARGUMENTS|!`touch sentinel`|${unfinished"
    );
    // Recognized tokens nested in unknown syntax have the same literal matching semantics.
    assert_eq!(
        skill("${unknown${HERMES_SESSION_ID}}", None)
            .unwrap()
            .render_instructions(&scope("run")),
        "${unknownrun}"
    );
}

#[test]
fn construction_and_deserialization_reject_invalid_paths_and_expansion_bombs() {
    for directory in ["", "relative/path", "/a/../b", "/a\0b"] {
        assert!(skill("body", Some(directory)).is_err(), "{directory:?}");
    }
    assert!(skill("body", Some(&format!("/{}", "x".repeat(32_768)))).is_err());
    assert!(skill(&"x".repeat(1_000_001), None).is_err());
    // Domain validation reserves the maximum 512-byte validated session value.
    let exact = format!("{}${{KIRIN_SESSION_ID}}", "x".repeat(1_000_000 - 512));
    let active = skill(&exact, None).unwrap();
    assert_eq!(
        active.render_instructions(&scope(&"s".repeat(512))).len(),
        1_000_000
    );
    assert!(skill(&format!("x{exact}"), None).is_err());
    let bomb = "${KIRIN_SKILL_DIR}".repeat(32);
    assert!(skill(&bomb, Some(&format!("/{}", "x".repeat(32_767)))).is_err());
    let mut json = serde_json::to_value(skill("body", None).unwrap()).unwrap();
    json["resource_directory"] = "relative".into();
    assert!(serde_json::from_value::<ActiveSkill>(json.clone()).is_err());
    json.as_object_mut().unwrap().remove("resource_directory");
    assert!(
        serde_json::from_value::<ActiveSkill>(json)
            .unwrap()
            .resource_directory
            .is_none()
    );
}

proptest! {
    #[test]
    fn token_streams_follow_an_independent_nonrecursive_oracle(
        tokens in prop::collection::vec(0u8..7, 1..100),
        suffix in "[a-zA-Z0-9 日本語]{1,30}",
        has_directory in any::<bool>(),
    ) {
        let directory = format!("/skills/${{HERMES_SESSION_ID}}/{suffix}");
        let session = format!("session-${{KIRIN_SKILL_DIR}}-{suffix}");
        let mut body = String::new();
        let mut expected = String::new();
        for token in tokens {
            let (raw, value) = match token {
                0 => ("${KIRIN_SKILL_DIR}", Some(directory.as_str())),
                1 => ("${HERMES_SKILL_DIR}", Some(directory.as_str())),
                2 => ("${KIRIN_SESSION_ID}", Some(session.as_str())),
                3 => ("${HERMES_SESSION_ID}", Some(session.as_str())),
                4 => ("${HOME}", None),
                5 => ("!`echo $HOME`", None),
                _ => ("日本語$$$", None),
            };
            body.push_str(raw);
            body.push('|');
            expected.push_str(if token < 2 && !has_directory { raw } else { value.unwrap_or(raw) });
            expected.push('|');
        }
        let active = skill(&body, has_directory.then_some(directory.as_str())).unwrap();
        prop_assert_eq!(active.render_instructions(&scope(&session)), expected);
        prop_assert_eq!(&active.instructions, &body);
    }
}

#[tokio::test]
async fn model_activation_renders_for_normal_turns_and_budget_finalization() {
    struct Source(ActiveSkill);
    impl SkillSource for Source {
        fn catalog(&self) -> Vec<SkillInfo> {
            vec![self.0.info.clone()]
        }
        fn activate(&self, name: &str) -> Result<ActiveSkill> {
            assert_eq!(name, "research");
            Ok(self.0.clone())
        }
        fn reference(&self, _: &str, _: &str) -> Result<String> {
            unreachable!("no references requested")
        }
    }
    struct Tools;
    #[async_trait]
    impl Toolbox for Tools {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![])
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            unreachable!("no external tools requested")
        }
    }
    struct Recorder(Mutex<Vec<ModelRequest>>);
    #[async_trait]
    impl Model for Recorder {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            let mut requests = self.0.lock().unwrap();
            let first = requests.is_empty();
            requests.push(request);
            ModelResponse::try_new(if first {
                ModelResponseData {
                    calls: vec![ToolCall::try_call(
                        "activate",
                        "activate_skill",
                        serde_json::json!({"name": "research"}),
                    )?],
                    ..Default::default()
                }
            } else {
                ModelResponseData {
                    text: "done".into(),
                    ..Default::default()
                }
            })
        }
    }
    for model_turns in [1, 2] {
        let source = Source(
            skill(
                "BODY dir=${HERMES_SKILL_DIR} session=${HERMES_SESSION_ID}",
                Some("/skills/research"),
            )
            .unwrap(),
        );
        let model = Recorder(Mutex::new(vec![]));
        let store = MemoryStore::default();
        let scope = scope("model-run");
        let engine = Engine::try_new(EngineOptions {
            model: &model,
            tools: &Tools,
            store: &store,
            skills: Some(&source),
            events: &NoEvents,
            budget: Budget::try_new(BudgetData {
                model_turns,
                ..Budget::default().into_data()
            })
            .unwrap(),
            system: "Help".into(),
        })
        .unwrap();
        let result = engine
            .run(
                RunInput::try_prompt(scope.clone(), "run").unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            result.termination,
            if model_turns == 1 {
                Termination::BudgetExhausted
            } else {
                Termination::FinalResponse
            }
        );
        {
            let requests = model.0.lock().unwrap();
            assert_eq!(requests.len(), 2);
            assert!(!requests[0].system.contains("BODY"));
            assert!(
                requests[1]
                    .system
                    .contains("BODY dir=/skills/research session=model-run")
            );
            assert!(!requests[1].system.contains("${HERMES_"));
        }
        let checkpoint = store.load(&scope.key().unwrap()).await.unwrap().unwrap();
        assert_eq!(
            checkpoint.skill_origins.get("research"),
            Some(&SkillOrigin::Model)
        );
        assert_eq!(
            checkpoint.active_skills.get("research"),
            Some(&source.0.info.digest)
        );
    }
}
