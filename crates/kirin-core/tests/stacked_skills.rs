use kirin_core::*;

fn catalog() -> Vec<SkillInfo> {
    [
        "research",
        "review",
        "write-notes",
        "four",
        "five",
        "six",
        "private",
    ]
    .into_iter()
    .map(|name| {
        SkillInfo::try_new(SkillInfoData {
            display_name: match name {
                "research" => Some("調査 手順".into()),
                "write-notes" => Some("Café Notes".into()),
                "six" => Some("Private".into()),
                _ => None,
            },
            name: name.into(),
            description: name.into(),
            digest: digest(name),
            model_invocable: true,
            user_invocable: name != "private",
        })
        .unwrap()
    })
    .collect()
}

#[test]
fn stacks_resolve_aliases_and_stop_at_unknown_repeated_or_fifth_command() {
    for (text, names, instruction) in [
        (
            "/RESEARCH /Write_Notes 日本語",
            vec!["research", "write-notes"],
            "日本語",
        ),
        (
            "/research /review /review tail",
            vec!["research", "review"],
            "/review tail",
        ),
        (
            "/research /missing /review tail",
            vec!["research"],
            "/missing /review tail",
        ),
        (
            "/research /private /review",
            vec!["research"],
            "/private /review",
        ),
        (
            "/research /research /review tail",
            vec!["research", "review"],
            "tail",
        ),
        (
            "/research //REVIEW tail",
            vec!["research", "review"],
            "tail",
        ),
        (
            "/research /review /write-notes /four /five /six tail",
            vec!["research", "review", "write-notes", "four", "five"],
            "/six tail",
        ),
        (
            "/research\n /review\t !`touch sentinel` $ARGUMENTS  ",
            vec!["research", "review"],
            "!`touch sentinel` $ARGUMENTS",
        ),
    ] {
        let command = SkillCommand::try_new(text).unwrap();
        let selected = command.resolve(&catalog()).unwrap();
        assert_eq!(selected.names(), names);
        assert_eq!(selected.instruction(), instruction);
        assert_eq!(command.as_str(), text);
    }
    for text in ["/missing", "/PRIVATE"] {
        assert!(
            SkillCommand::try_new(text)
                .unwrap()
                .resolve(&catalog())
                .is_err()
        );
    }
}

#[test]
fn command_deserialization_validates_before_exposing_an_instance() {
    let command: SkillCommand = serde_json::from_str("\"/WRITE_NOTES tail\"").unwrap();
    assert_eq!(command.name(), "write-notes");
    assert_eq!(command.arguments(), "tail");
    assert_eq!(
        serde_json::to_string(&command).unwrap(),
        "\"/WRITE_NOTES tail\""
    );
    for text in ["\"/../escape\"", "\"/\"", "{}", "null"] {
        assert!(serde_json::from_str::<SkillCommand>(text).is_err());
    }
}

#[test]
fn shared_fixtures_match_the_pinned_hermes_command_contract() {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/hermes_skill_commands.json")).unwrap();
    for case in cases.as_array().unwrap() {
        let command = SkillCommand::try_new(case["text"].as_str().unwrap()).unwrap();
        let selection = command.resolve(&catalog()).unwrap();
        assert_eq!(
            serde_json::to_value(selection.names()).unwrap(),
            case["names"],
            "{case}"
        );
        assert_eq!(
            selection.instruction(),
            case["instruction"].as_str().unwrap(),
            "{case}"
        );
    }
}

mod engine_boundary {
    use super::*;
    use async_trait::async_trait;
    use kirin_store::MemoryStore;
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use tokio_util::sync::CancellationToken;

    #[test]
    fn default_reference_reads_bind_to_current_selection_instead_of_published_catalog() {
        struct Partial {
            current: Mutex<Vec<SkillInfo>>,
            reads: std::sync::atomic::AtomicUsize,
            change_on_read: AtomicBool,
        }
        #[async_trait]
        impl SkillSource for Partial {
            fn catalog(&self) -> Vec<SkillInfo> {
                vec![]
            }
            fn selection_catalog(&self) -> Vec<SkillInfo> {
                self.current.lock().unwrap().clone()
            }
            fn activate(&self, _: &str) -> Result<ActiveSkill> {
                unreachable!()
            }
            fn reference(&self, _: &str, _: &str) -> Result<String> {
                self.reads.fetch_add(1, Ordering::SeqCst);
                if self.change_on_read.load(Ordering::SeqCst) {
                    self.current.lock().unwrap().clear();
                }
                Ok("reference body".into())
            }
        }
        let source = Partial {
            current: Mutex::new(vec![catalog().remove(0)]),
            reads: Default::default(),
            change_on_read: AtomicBool::new(false),
        };
        assert!(matches!(
            source.reference_at("research", "guide.md", &digest("old")),
            Err(Error::Integrity)
        ));
        assert_eq!(source.reads.load(Ordering::SeqCst), 0);
        assert_eq!(
            source
                .reference_at("research", "guide.md", &digest("research"))
                .unwrap(),
            "reference body"
        );
        source.change_on_read.store(true, Ordering::SeqCst);
        assert!(matches!(
            source.reference_at("research", "guide.md", &digest("research")),
            Err(Error::Integrity)
        ));
        assert_eq!(source.reads.load(Ordering::SeqCst), 2);
        assert!(source.catalog().is_empty());
    }

    struct Source {
        refreshed: AtomicBool,
        block: bool,
    }
    #[async_trait]
    impl SkillSource for Source {
        async fn refresh_async(&self, cancel: CancellationToken) -> Result<()> {
            if self.block {
                cancel.cancelled().await;
                return Err(Error::Cancelled);
            }
            self.refreshed.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn catalog(&self) -> Vec<SkillInfo> {
            if self.refreshed.load(Ordering::SeqCst) {
                catalog()
            } else {
                vec![]
            }
        }
        fn activate(&self, name: &str) -> Result<ActiveSkill> {
            ActiveSkill::try_new(ActiveSkillData {
                info: self
                    .catalog()
                    .into_iter()
                    .find(|info| info.name == name)
                    .unwrap(),
                instructions: format!("BODY_{name}"),
                resource_directory: None,
                allowed_tools: vec![],
                references: vec![],
            })
        }
        fn reference(&self, _: &str, _: &str) -> Result<String> {
            unreachable!()
        }
    }
    struct Tools;
    #[async_trait]
    impl Toolbox for Tools {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![])
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            unreachable!()
        }
    }
    #[derive(Default)]
    struct Recorder(Mutex<Vec<ModelRequest>>);
    #[async_trait]
    impl Model for Recorder {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            self.0.lock().unwrap().push(request);
            ModelResponse::try_new(ModelResponseData {
                text: "done".into(),
                ..Default::default()
            })
        }
    }
    #[derive(Default)]
    struct ReadOnlyStore(MemoryStore);
    #[async_trait]
    impl CheckpointStore for ReadOnlyStore {
        async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
            self.0.acquire(key).await
        }
        async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
            self.0.load(key).await
        }
        async fn save(&self, _: &str, _: u64, _: &Checkpoint) -> Result<u64> {
            panic!("must not save state")
        }
        async fn load_revision(&self, _: &str, _: u64) -> Result<Checkpoint> {
            panic!("must not load history")
        }
    }
    fn input(command: &str, deactivate: &[&str]) -> RunInput {
        serde_json::from_value(serde_json::json!({
            "scope":{"principal":"user","tenant":"team","session":"fresh"},
            "skill_command":command, "deactivate_skills":deactivate
        }))
        .unwrap()
    }
    fn engine<'a>(
        source: &'a Source,
        store: &'a dyn CheckpointStore,
        model: &'a Recorder,
    ) -> Engine<'a> {
        Engine::try_new(EngineOptions {
            model,
            tools: &Tools,
            store,
            skills: Some(source),
            events: &NoEvents,
            budget: Budget::default(),
            system: "Help".into(),
        })
        .unwrap()
    }
    #[tokio::test]
    async fn command_selection_uses_refreshed_metadata_in_library_runs() {
        let source = Source {
            refreshed: AtomicBool::new(false),
            block: false,
        };
        assert!(source.catalog().is_empty());
        let store = MemoryStore::default();
        let model = Recorder::default();
        let input = input("/RESEARCH /Write_Notes 日本語", &[]);
        let key = input.scope.key().unwrap();
        engine(&source, &store, &model)
            .run(input, CancellationToken::new())
            .await
            .unwrap();
        let checkpoint = store.load(&key).await.unwrap().unwrap();
        assert_eq!(checkpoint.active_skills.len(), 2);
        assert!(
            checkpoint
                .skill_origins
                .values()
                .all(|origin| *origin == SkillOrigin::User)
        );
        let requests = model.0.lock().unwrap();
        assert!(requests[0].system.contains("BODY_research"));
        assert!(requests[0].system.contains("BODY_write-notes"));
        assert!(
            matches!(requests[0].messages[0].as_ref(), MessageData::User { text } if text == "/RESEARCH /Write_Notes 日本語")
        );
    }
    #[tokio::test]
    async fn unicode_aliases_persist_canonical_ids_and_user_origin() {
        let source = Source {
            refreshed: AtomicBool::new(false),
            block: false,
        };
        let store = MemoryStore::default();
        let model = Recorder::default();
        let command = "/調査_手順 /CAFÉ_notes 日本語";
        let input = input(command, &[]);
        let key = input.scope.key().unwrap();
        engine(&source, &store, &model)
            .run(input, CancellationToken::new())
            .await
            .unwrap();
        let checkpoint = store.load(&key).await.unwrap().unwrap();
        assert_eq!(
            checkpoint
                .active_skills
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["research", "write-notes"]
        );
        assert_eq!(
            checkpoint
                .skill_origins
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["research", "write-notes"]
        );
        assert!(
            checkpoint
                .skill_origins
                .values()
                .all(|origin| *origin == SkillOrigin::User)
        );
        let requests = model.0.lock().unwrap();
        assert!(requests[0].system.contains("BODY_research"));
        assert!(requests[0].system.contains("BODY_write-notes"));
        assert!(
            matches!(requests[0].messages[0].as_ref(), MessageData::User { text } if text == command)
        );
    }
    #[tokio::test]
    async fn invalid_selection_rejects_before_checkpoint_mutation() {
        let source = Source {
            refreshed: AtomicBool::new(false),
            block: false,
        };
        let model = Recorder::default();
        let store = ReadOnlyStore::default();
        for (command, deactivate) in [
            ("/missing", vec![]),
            ("/private", vec![]),
            ("/research /review", vec!["review"]),
        ] {
            assert!(matches!(
                engine(&source, &store, &model)
                    .run(input(command, &deactivate), CancellationToken::new())
                    .await,
                Err(Error::Invalid(_))
            ));
        }
        assert!(model.0.lock().unwrap().is_empty());
        let mut value = serde_json::to_value(input("/research", &[])).unwrap();
        value["prompt"] = "conflict".into();
        assert!(serde_json::from_value::<RunInput>(value).is_err());
    }
    #[tokio::test]
    async fn source_projection_hides_aliases_and_reserves_hidden_canonical_ids() {
        struct Projected;
        #[async_trait]
        impl SkillSource for Projected {
            fn catalog(&self) -> Vec<SkillInfo> {
                catalog()
                    .into_iter()
                    .map(|info| {
                        if info.name != "research" {
                            return info;
                        }
                        let mut data = info.into_data();
                        data.display_name = Some("Write Notes".into());
                        SkillInfo::try_new(data).unwrap()
                    })
                    .collect()
            }
            fn catalog_for(&self, _: SkillOrigin) -> Vec<SkillInfo> {
                self.catalog()
                    .into_iter()
                    .filter(|info| info.name != "write-notes")
                    .collect()
            }
            fn activate(&self, _: &str) -> Result<ActiveSkill> {
                panic!("hidden selection must not load a body")
            }
            fn reference(&self, _: &str, _: &str) -> Result<String> {
                unreachable!()
            }
        }
        let source = Projected;
        let model = Recorder::default();
        let store = ReadOnlyStore::default();
        for command in ["/write-notes", "/café-notes"] {
            let engine = Engine::try_new(EngineOptions {
                model: &model,
                tools: &Tools,
                store: &store,
                skills: Some(&source),
                events: &NoEvents,
                budget: Budget::default(),
                system: "Help".into(),
            })
            .unwrap();
            assert!(matches!(
                engine
                    .run(input(command, &[]), CancellationToken::new())
                    .await,
                Err(Error::Invalid(_))
            ));
        }
        assert!(model.0.lock().unwrap().is_empty());
    }
    #[tokio::test]
    async fn command_catalog_refresh_cancellation_releases_session_lease() {
        let source = Source {
            refreshed: AtomicBool::new(false),
            block: true,
        };
        let model = Recorder::default();
        let store = ReadOnlyStore::default();
        let key = input("/research /review", &[]).scope.key().unwrap();
        let engine = engine(&source, &store, &model);
        let cancel = CancellationToken::new();
        let (result, ()) = tokio::join!(
            engine.run(input("/research /review", &[]), cancel.clone()),
            async {
                tokio::task::yield_now().await;
                cancel.cancel();
            }
        );
        assert!(matches!(result, Err(Error::Cancelled)));
        assert!(model.0.lock().unwrap().is_empty());
        // Admission reads are required before skill I/O, but cancellation must
        // leave no checkpoint and immediately release the full-run lease.
        assert!(store.load(&key).await.unwrap().is_none());
        let _lease = store.acquire(&key).await.unwrap();
    }
}
