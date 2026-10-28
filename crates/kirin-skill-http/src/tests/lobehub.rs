use super::*;

fn fixture_source(fixture: &Fixture) -> LobeHubSource {
    let mut source = LobeHubSource::try_new(Duration::from_secs(5)).unwrap();
    source.http.test_addresses = fixture.source.test_addresses.clone();
    source.base = Url::parse(&format!(
        "{}/",
        fixture
            .index
            .index_url()
            .split("/.well-known")
            .next()
            .unwrap()
    ))
    .unwrap();
    source
}

fn agent(version: u8) -> Value {
    json!({"identifier":"research", "meta":{"title":"Research assistant", "description":"Research: facts\nand evidence", "tags":["science","日本語"]}, "config":{"systemRole":format!("Check evidence {version}.\nRetain every line.\n")}})
}

#[test]
fn checked_lobehub_identifiers_and_metadata_reject_invalid_wire_values() {
    for value in ["research", "lobehub/research"] {
        let address = LobeHubSkill::try_new(value).unwrap();
        assert_eq!(address.name(), "research");
        assert_eq!(address.identifier(), "lobehub/research");
        let wire = serde_json::to_value(&address).unwrap();
        assert_eq!(
            serde_json::from_value::<LobeHubSkill>(wire).unwrap().name(),
            "research"
        );
    }
    for value in [
        "",
        "../outside",
        "lobehub/../outside",
        "lobehub/a/b",
        "Bad",
        "a_b",
        "a--b",
        "a?token=secret",
    ] {
        assert!(LobeHubSkill::try_new(value).is_err(), "{value}");
        assert!(serde_json::from_value::<LobeHubSkill>(json!(value)).is_err());
    }
    assert!(LobeHubSource::try_new(Duration::ZERO).is_err());
    let address = LobeHubSkill::try_new("research").unwrap();
    assert!(LobeHubEntry::try_new(address.clone(), "x".repeat(4097), "".into(), vec![]).is_err());
    assert!(
        LobeHubEntry::try_new(address, "Title".into(), "".into(), vec!["x".repeat(257)]).is_err()
    );
}

#[tokio::test]
async fn search_inspect_fetch_and_review_use_checked_registry_data() {
    let fixture = Fixture::new().await;
    let source = fixture_source(&fixture);
    fixture.rows.lock().unwrap().insert(
        "/index.json".into(),
        (
            200,
            serde_json::to_vec(&json!({"agents":[agent(0)]})).unwrap(),
            None,
        ),
    );
    fixture.rows.lock().unwrap().insert(
        "/research.json".into(),
        (200, serde_json::to_vec(&agent(1)).unwrap(), None),
    );
    let entries = source
        .search("SCIENCE", 10, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].address().name(), "research");
    assert_eq!(entries[0].tags(), ["science", "日本語"]);
    let restored: LobeHubEntry =
        serde_json::from_value(serde_json::to_value(&entries[0]).unwrap()).unwrap();
    assert_eq!(restored.description(), "Research: facts\nand evidence");
    let address = LobeHubSkill::try_new("lobehub/research").unwrap();
    assert!(
        source
            .inspect(&address, CancellationToken::new())
            .await
            .unwrap()
            .is_some()
    );
    let package = source
        .fetch(&address, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        fixture.calls(),
        ["/index.json", "/index.json", "/research.json"]
    );
    assert_eq!(package.name(), "research");
    assert_eq!(package.source().provider(), "lobehub");
    assert_eq!(package.source().identifier(), "lobehub/research");
    assert_eq!(package.files().len(), 1);
    let root = std::str::from_utf8(&package.files()["SKILL.md"]).unwrap();
    let parsed = kirin_skills::ParsedSkill::try_new(root).unwrap();
    assert_eq!(parsed.description(), "Research: facts\nand evidence");
    assert!(root.ends_with("Check evidence 1.\nRetain every line.\n\n"));
    let directory = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(directory.path()).unwrap();
    let reviewed = ReviewedPackage::try_new(package.clone(), &package.digest()).unwrap();
    store.install(&reviewed, 0).unwrap();
    assert_eq!(
        SkillStore::try_open(directory.path())
            .unwrap()
            .packages()
            .unwrap()
            .1[0]
            .digest(),
        package.digest()
    );
}

#[tokio::test]
async fn invalid_unmatched_entries_and_response_identity_fail_atomically() {
    let fixture = Fixture::new().await;
    let source = fixture_source(&fixture);
    fixture.rows.lock().unwrap().insert(
        "/index.json".into(),
        (
            200,
            serde_json::to_vec(&json!({"agents":[agent(0),{"identifier":"../escape"}]})).unwrap(),
            None,
        ),
    );
    assert!(matches!(
        source.search("research", 1, CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    let address = LobeHubSkill::try_new("research").unwrap();
    for value in [
        json!({"identifier":"other","meta":{"description":"Description"}}),
        json!({"identifier":"research","meta":{"description":""}}),
        json!({"identifier":"research","meta":{"description":"Description"},"config":{"systemRole":42}}),
    ] {
        fixture.rows.lock().unwrap().insert(
            "/research.json".into(),
            (200, serde_json::to_vec(&value).unwrap(), None),
        );
        assert!(matches!(
            source.fetch(&address, CancellationToken::new()).await,
            Err(Error::Invalid(_))
        ));
    }
    fixture.calls.lock().unwrap().clear();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        source.fetch(&address, cancel).await,
        Err(Error::Cancelled)
    ));
    assert!(fixture.calls().is_empty());
    assert!(
        source
            .search("", 0, CancellationToken::new())
            .await
            .is_err()
    );
    assert!(fixture.calls().is_empty());
}

fn row(fixture: &Fixture, path: &str, value: &Value) {
    fixture
        .rows
        .lock()
        .unwrap()
        .insert(path.into(), (200, serde_json::to_vec(value).unwrap(), None));
}

#[tokio::test]
async fn pinned_hermes_shared_search_and_conversion_cases() {
    let cases: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/hermes_lobehub.json")).unwrap();
    let fixture = Fixture::new().await;
    let source = fixture_source(&fixture);
    for case in cases["search"].as_array().unwrap() {
        fixture.calls.lock().unwrap().clear();
        row(&fixture, "/index.json", &case["index"]);
        let entries = source
            .search(
                case["query"].as_str().unwrap(),
                case["limit"].as_u64().unwrap() as usize,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let observed: Vec<Value> = entries.iter().map(|entry| json!({"name":entry.address().name(),"description":entry.description(),"tags":entry.tags()})).collect();
        assert_eq!(json!(observed), case["expected"], "{}", case["id"]);
        assert_eq!(fixture.calls(), ["/index.json"]);
    }
    for case in cases["fetch"].as_array().unwrap() {
        fixture.calls.lock().unwrap().clear();
        let address = LobeHubSkill::try_new(case["identifier"].as_str().unwrap()).unwrap();
        let path = format!("/{}.json", case["name"].as_str().unwrap());
        row(&fixture, &path, &case["agent"]);
        let package = source
            .fetch(&address, CancellationToken::new())
            .await
            .unwrap();
        let root = std::str::from_utf8(&package.files()["SKILL.md"]).unwrap();
        let (_, body) = root
            .strip_prefix("---\n")
            .unwrap()
            .split_once("---\n\n")
            .unwrap();
        assert_eq!(body, case["body"].as_str().unwrap(), "{}", case["id"]);
        let parsed = kirin_skills::ParsedSkill::try_new(root).unwrap();
        assert_eq!(parsed.name(), address.name());
        assert_eq!(
            parsed.description(),
            case["agent"]["meta"]["description"].as_str().unwrap()
        );
        let front = root
            .strip_prefix("---\n")
            .unwrap()
            .split_once("---\n\n")
            .unwrap()
            .0;
        let front: Value = serde_yaml::from_str(front).unwrap();
        assert_eq!(
            front["metadata"]["hermes"]["tags"],
            case["agent"]["meta"]["tags"]
        );
        assert_eq!(package.source().provider(), "lobehub");
        assert_eq!(
            package.source().identifier(),
            format!("lobehub/{}", address.name())
        );
        assert_eq!(fixture.calls(), [path]);
    }
}

#[tokio::test]
async fn catalog_shape_bounds_and_malformed_wire_are_rejected_before_filtering() {
    let fixture = Fixture::new().await;
    let source = fixture_source(&fixture);
    for value in [
        json!(null),
        json!({}),
        json!({"agents":42}),
        json!([agent(0), agent(1)]),
        json!([{"identifier":"research","meta":42}]),
        json!([{"identifier":"research","meta":{"tags":[42]}}]),
        json!([{"identifier":"research","meta":{"title":"x".repeat(4097)}}]),
        json!([{"identifier":"research","meta":{"description":"x".repeat(32_001)}}]),
        json!([{"identifier":"research","meta":{"tags":vec!["a";65]}}]),
        json!([{"identifier":"research","meta":{"tags":["\n"]}}]),
    ] {
        row(&fixture, "/index.json", &value);
        assert!(matches!(
            source.search("absent", 1, CancellationToken::new()).await,
            Err(Error::Invalid(_))
        ));
    }
    row(&fixture, "/index.json", &json!([]));
    assert!(
        source
            .inspect(
                &LobeHubSkill::try_new("missing").unwrap(),
                CancellationToken::new()
            )
            .await
            .unwrap()
            .is_none()
    );
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/index.json".into(), (200, b"{".to_vec(), None));
    assert!(matches!(
        source.search("", 1, CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    let address = LobeHubSkill::try_new("research").unwrap();
    for value in [
        json!({"meta":{"description":"No identity"}}),
        json!({"identifier":"research","config":false}),
        json!({"identifier":"research","meta":{"description":"Valid"},"config":{"systemRole":"x".repeat(25_000)}}),
    ] {
        row(&fixture, "/research.json", &value);
        assert!(matches!(
            source.fetch(&address, CancellationToken::new()).await,
            Err(Error::Invalid(_))
        ));
    }
    let mut value = agent(0);
    value["meta"]["description"] = json!("界".repeat(501));
    row(&fixture, "/research.json", &value);
    let package = source
        .fetch(&address, CancellationToken::new())
        .await
        .unwrap();
    let parsed = kirin_skills::ParsedSkill::try_new(
        std::str::from_utf8(&package.files()["SKILL.md"]).unwrap(),
    )
    .unwrap();
    assert_eq!(parsed.description(), "界".repeat(500));
    assert_eq!(
        LobeHubSource::try_new(Duration::from_secs(30))
            .unwrap()
            .base
            .as_str(),
        "https://chat-agents.lobehub.com/"
    );
    fixture.calls.lock().unwrap().clear();
    for (query, limit) in [("", 101), ("", 0), (&"x".repeat(4097), 1)] {
        assert!(matches!(
            source.search(query, limit, CancellationToken::new()).await,
            Err(Error::Invalid(_))
        ));
    }
    assert!(fixture.calls().is_empty());
}

#[derive(Clone, Debug)]
enum Operation {
    Acquire { version: u8, fault: u8 },
    Search { fault: u8 },
    Install { stale: bool, approved: bool },
    Remove { stale: bool },
    Reload,
}
#[derive(Default, Debug)]
struct Model {
    candidate: u8,
    installed: Option<u8>,
    revision: u64,
}
#[derive(Debug)]
enum Outcome {
    Ok,
    Invalid,
    Adapter,
    Cancelled,
    Conflict,
}
fn advance(model: &mut Model, operation: &Operation) -> Outcome {
    match *operation {
        Operation::Acquire { version, fault } => match fault {
            0 => {
                model.candidate = version;
                Outcome::Ok
            }
            1 | 2 => Outcome::Invalid,
            3 => Outcome::Adapter,
            _ => Outcome::Cancelled,
        },
        Operation::Search { fault } => match fault {
            0 => Outcome::Ok,
            1 => Outcome::Invalid,
            _ => Outcome::Adapter,
        },
        Operation::Install { stale, approved } => {
            if !approved {
                return Outcome::Invalid;
            }
            if stale {
                return Outcome::Conflict;
            }
            if model.installed != Some(model.candidate) {
                model.installed = Some(model.candidate);
                model.revision += 1;
            }
            Outcome::Ok
        }
        Operation::Remove { stale } => {
            if stale {
                return Outcome::Conflict;
            }
            if model.installed.take().is_some() {
                model.revision += 1;
            }
            Outcome::Ok
        }
        Operation::Reload => Outcome::Ok,
    }
}
fn check<T: std::fmt::Debug>(
    actual: &Result<T>,
    expected: &Outcome,
    step: usize,
    operation: &Operation,
    model: &Model,
) {
    assert!(
        matches!(
            (expected, actual),
            (Outcome::Ok, Ok(_))
                | (Outcome::Invalid, Err(Error::Invalid(_)))
                | (Outcome::Adapter, Err(Error::Adapter(_)))
                | (Outcome::Cancelled, Err(Error::Cancelled))
                | (Outcome::Conflict, Err(Error::Conflict))
        ),
        "step {step}: {operation:?}, {model:?}, expected {expected:?}, actual {actual:?}"
    );
}
fn check_package(package: &kirin_skill_store::SkillPackage, version: u8) {
    assert_eq!(package.name(), "research");
    assert_eq!(package.source().provider(), "lobehub");
    assert_eq!(package.source().identifier(), "lobehub/research");
    assert_eq!(package.files().len(), 1);
    let root = std::str::from_utf8(&package.files()["SKILL.md"]).unwrap();
    assert!(root.ends_with(&format!("# Research assistant\n\nResearch: facts\nand evidence\n\n## Instructions\n\nCheck evidence {version}.\nRetain every line.\n\n")));
    assert_eq!(
        kirin_skills::ParsedSkill::try_new(root)
            .unwrap()
            .description(),
        "Research: facts\nand evidence"
    );
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn fetch_review_install_remove_and_reload_histories(operations in prop::collection::vec(prop_oneof![
        5 => (0u8..4, prop_oneof![5 => Just(0u8), 1 => 1u8..5]).prop_map(|(version,fault)| Operation::Acquire { version, fault }),
        3 => (0u8..3).prop_map(|fault| Operation::Search { fault }),
        4 => (any::<bool>(),any::<bool>()).prop_map(|(stale,approved)| Operation::Install { stale, approved }),
        2 => any::<bool>().prop_map(|stale| Operation::Remove { stale }),
        1 => Just(Operation::Reload),
    ],1..25)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let fixture=Fixture::new().await;
            let source=fixture_source(&fixture);
            let address=LobeHubSkill::try_new("research").unwrap();
            row(&fixture,"/research.json",&agent(0));
            let mut candidate=source.fetch(&address,CancellationToken::new()).await.unwrap();
            let directory=tempfile::tempdir().unwrap();
            let saved=directory.path().join("candidate.json");
            let root=directory.path().join("store");
            std::fs::write(&saved,serde_json::to_vec(&candidate).unwrap()).unwrap();
            let store=SkillStore::try_new(&root).unwrap();
            let mut model=Model::default();
            for (step,operation) in operations.iter().enumerate() {
                let before=std::fs::read(&saved).unwrap();
                let old_revision=model.revision;
                let expected=advance(&mut model,operation);
                fixture.calls.lock().unwrap().clear();
                match *operation {
                    Operation::Acquire {version,fault} => {
                        let mut value=agent(version);
                        if fault==1 {value["identifier"]=json!("other");}
                        if fault==2 {value["meta"]["description"]=json!("");}
                        row(&fixture,"/research.json",&value);
                        if fault==3 { fixture.rows.lock().unwrap().insert("/research.json".into(),(503,vec![],None)); }
                        let cancel=CancellationToken::new(); if fault==4 {cancel.cancel();}
                        let result=source.fetch(&address,cancel).await;
                        check(&result,&expected,step,operation,&model);
                        if fault==4 {assert!(fixture.calls().is_empty());} else {assert_eq!(fixture.calls(),["/research.json"]);}
                        if let Ok(package)=result {candidate=package;std::fs::write(&saved,serde_json::to_vec(&candidate).unwrap()).unwrap();}
                    },
                    Operation::Search {fault} => {
                        let index=if fault==1 {json!([agent(0),{"identifier":"../bad"}])} else {json!([agent(0)])};
                        row(&fixture,"/index.json",&index);
                        if fault==2 {fixture.rows.lock().unwrap().insert("/index.json".into(),(500,vec![],None));}
                        let result=source.search("SCIENCE",1,CancellationToken::new()).await;
                        check(&result,&expected,step,operation,&model);
                        if let Ok(entries)=result {assert_eq!(entries.len(),1);assert_eq!(entries[0].address().name(),"research");}
                        assert_eq!(fixture.calls(),["/index.json"]);
                    },
                    Operation::Install {stale,approved} => {
                        let digest=if approved {candidate.digest()} else {"0".repeat(64)};
                        let result=ReviewedPackage::try_new(candidate.clone(),&digest).and_then(|reviewed|store.install(&reviewed,old_revision+u64::from(stale)));
                        check(&result,&expected,step,operation,&model);
                    },
                    Operation::Remove {stale} => {
                        let result=store.uninstall("research",old_revision+u64::from(stale));
                        check(&result,&expected,step,operation,&model);
                    },
                    Operation::Reload => {
                        let result=serde_json::from_slice::<kirin_skill_store::SkillPackage>(&std::fs::read(&saved).unwrap()).map_err(Error::from);
                        check(&result,&expected,step,operation,&model);
                        candidate=result.unwrap();
                    },
                }
                if !matches!(expected,Outcome::Ok) {assert_eq!(std::fs::read(&saved).unwrap(),before);}
                check_package(&candidate,model.candidate);
                let reloaded:kirin_skill_store::SkillPackage=serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
                check_package(&reloaded,model.candidate);
                assert_eq!(candidate.digest(),reloaded.digest());
                let (revision,packages)=SkillStore::try_open(&root).unwrap().packages().unwrap();
                assert_eq!(revision,model.revision,"step {step}: {operation:?}, {model:?}");
                assert_eq!(packages.len(),usize::from(model.installed.is_some()));
                if let Some(version)=model.installed {check_package(&packages[0],version);}
            }
        });
    }
}

#[tokio::test]
async fn catalog_and_agent_transfer_limits_are_inclusive() {
    let fixture = Fixture::new().await;
    let source = fixture_source(&fixture);
    let mut agents: Vec<Value> = (0..20_000)
        .map(|n| json!({"identifier":format!("agent-{n}")}))
        .collect();
    row(&fixture, "/index.json", &json!(agents));
    assert_eq!(
        source
            .search("", 1, CancellationToken::new())
            .await
            .unwrap()[0]
            .address()
            .name(),
        "agent-0"
    );
    agents.push(json!({"identifier":"one-too-many"}));
    row(&fixture, "/index.json", &json!(agents));
    assert!(matches!(
        source.search("", 1, CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    let mut bytes = b"[]".to_vec();
    bytes.resize(16_000_000, b' ');
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/index.json".into(), (200, bytes.clone(), None));
    assert!(
        source
            .search("", 1, CancellationToken::new())
            .await
            .unwrap()
            .is_empty()
    );
    bytes.push(b' ');
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/index.json".into(), (200, bytes, None));
    assert!(matches!(
        source.search("", 1, CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    let address = LobeHubSkill::try_new("research").unwrap();
    let mut bytes = serde_json::to_vec(&agent(0)).unwrap();
    bytes.resize(1_000_000, b' ');
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/research.json".into(), (200, bytes.clone(), None));
    assert!(
        source
            .fetch(&address, CancellationToken::new())
            .await
            .is_ok()
    );
    bytes.push(b' ');
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/research.json".into(), (200, bytes, None));
    assert!(matches!(
        source.fetch(&address, CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
}

#[test]
fn entry_deserialization_rechecks_private_field_invariants() {
    let entry = LobeHubEntry::try_new(
        LobeHubSkill::try_new("research").unwrap(),
        "Title".into(),
        "Description".into(),
        vec![],
    )
    .unwrap();
    let original = serde_json::to_value(entry).unwrap();
    for (field, value) in [
        ("title", json!("x".repeat(4097))),
        ("description", json!("x".repeat(32_001))),
        ("tags", json!(["\n"])),
        ("address", json!("../unsafe")),
        ("unknown", json!(true)),
    ] {
        let mut wire = original.clone();
        wire[field] = value;
        assert!(
            serde_json::from_value::<LobeHubEntry>(wire).is_err(),
            "{field}"
        );
    }
}
