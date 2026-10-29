use super::*;
use kirin_mcp::{McpResourceProvider, McpResourceRequest};
use kirin_skills::{SkillCandidate, SkillObservation, SkillProvider};
use serde_json::{Value, json};

struct Provider(&'static str);
impl Provider {
    fn skill(&self) -> ActiveSkill {
        ActiveSkill::try_new(ActiveSkillData {
            resource_directory: None,
            info: SkillInfo::try_new(SkillInfoData {
                display_name: None,
                name: "research".into(),
                description: self.0.into(),
                digest: digest(self.0),
                model_invocable: true,
                user_invocable: true,
            })
            .unwrap(),
            instructions: self.0.into(),
            allowed_tools: vec![],
            references: vec![],
        })
        .unwrap()
    }
}
impl SkillProvider for Provider {
    fn list(&self) -> Result<SkillObservation> {
        SkillObservation::try_new(
            vec![SkillCandidate::try_new(
                self.skill().info.clone(),
                "shared".into(),
                0.0,
                Value::Null,
            )?],
            true,
        )
    }
    fn get(&self, _: &SkillCandidate) -> Result<ActiveSkill> {
        Ok(self.skill())
    }
    fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
        Ok(self.0.into())
    }
}
#[async_trait]
impl McpResourceProvider for Provider {
    async fn request(&self, _: &McpResourceRequest, _: CancellationToken) -> Result<Value> {
        Ok(json!({"body": self.0}))
    }
}
struct Observer {
    body: &'static str,
    requests: Mutex<Vec<ModelRequest>>,
}
#[async_trait]
impl Model for Observer {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        assert!(request.system.contains(self.body));
        assert!(!request.system.contains(if self.body == "ALPHA_BODY" {
            "BETA_BODY"
        } else {
            "ALPHA_BODY"
        }));
        let done = request.messages.iter().any(|message| matches!(message.as_ref(), MessageData::Tool { result, .. } if result.data() == json!({"body": self.body})));
        self.requests.lock().unwrap().push(request);
        ModelResponse::try_new(ModelResponseData {
            text: if done {
                self.body.into()
            } else {
                String::new()
            },
            calls: if done {
                vec![]
            } else {
                vec![ToolCall::try_call(
                    "read",
                    "read_mcp_resource",
                    json!({"server":"docs", "uri":"docs://same"}),
                )?]
            },
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn prepared_skills_and_mcp_resources_are_isolated_and_automatically_disposed() {
    check_prepared_providers(false).await;
}

#[tokio::test]
async fn durable_prepared_skills_and_mcp_resources_use_bound_invocations() {
    check_prepared_providers(true).await;
}

async fn check_prepared_providers(durable: bool) {
    let host = runtime(2);
    let mut handles = vec![];
    let mut scopes = vec![];
    for (session, body) in [("a", "ALPHA_BODY"), ("b", "BETA_BODY")] {
        let model = Arc::new(Observer {
            body,
            requests: Mutex::new(vec![]),
        });
        let (send, receive) = tokio::sync::oneshot::channel();
        let setup = {
            let model = model.clone();
            move |setup: kirin_cli::SessionSetup| async move {
                let scope = setup.scope().clone();
                setup
                    .try_adapters(
                        model,
                        Arc::new(setup.scope().resources()?),
                        Some(Arc::new(setup.scope().skills())),
                    )?
                    .try_with_commit(move || {
                        scope.register_skill_provider("shared", Arc::new(Provider(body)))?;
                        scope.register_resource("docs", Arc::new(Provider(body)))?;
                        assert!(send.send(scope).is_ok());
                        Ok(())
                    })
            }
        };
        let preparation = if durable {
            host.try_prepare_durable_session(
                session.into(),
                SessionAdmission::try_new(SessionAdmissionData {
                    mode: SessionMode::Create,
                    binding: SessionBinding::try_new(SessionBindingData {
                        cwd: "/project".into(),
                        profile: digest("providers"),
                    })
                    .unwrap(),
                })
                .unwrap(),
                setup,
            )
        } else {
            host.try_prepare_session(session.into(), setup)
        }
        .unwrap();
        preparation.ready().await.unwrap();
        scopes.push(receive.await.unwrap());
        let mut data = input(session);
        data.skills = vec!["research".into()];
        assert_eq!(
            host.invoke(data, CancellationToken::new())
                .await
                .unwrap()
                .output,
            body
        );
        assert_eq!(model.requests.lock().unwrap().len(), 2);
        handles.push(preparation);
    }
    handles[0].dispose().await.unwrap();
    assert!(
        scopes[0]
            .resources()
            .unwrap()
            .catalog()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(scopes[0].skills().observe().unwrap().catalog().is_empty());
    assert_eq!(
        scopes[1]
            .resources()
            .unwrap()
            .catalog()
            .await
            .unwrap()
            .len(),
        3
    );
    assert_eq!(scopes[1].skills().observe().unwrap().catalog().len(), 1);
    assert_eq!(
        host.invoke(input("b"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "BETA_BODY"
    );
    host.shutdown().await.unwrap();
    assert!(
        scopes[1]
            .resources()
            .unwrap()
            .catalog()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(scopes[1].skills().observe().unwrap().catalog().is_empty());
    handles[1].dispose().await.unwrap();
}
