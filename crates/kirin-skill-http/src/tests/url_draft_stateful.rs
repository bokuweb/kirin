//! Independent state model; every command observes real draft/store reloads.
use super::*;

#[derive(Debug, Clone)]
enum Operation {
    Acquire { version: u8, fault: u8 },
    Name { choice: u8, bad_description: bool },
    Install { stale: bool, approved: bool },
    Remove { choice: u8, stale: bool },
    Reload { corrupt: bool },
}

#[derive(Debug, Default)]
struct DraftModel {
    raw: u8,
    candidate: (u8, u8),
    installed: BTreeMap<u8, u8>,
    revision: u64,
}

#[derive(Debug)]
enum Outcome {
    Ok,
    Invalid,
    Integrity,
    Adapter,
    Cancelled,
    Conflict,
    Json,
}

// These transitions depend only on small primitive inputs, never package parsers/digests.
fn advance(model: &mut DraftModel, operation: &Operation) -> Outcome {
    match *operation {
        Operation::Acquire { version, fault } => match fault {
            0 => {
                model.raw = version;
                Outcome::Ok
            }
            1 => Outcome::Integrity,
            2 => Outcome::Invalid,
            3 => Outcome::Cancelled,
            _ => Outcome::Adapter,
        },
        Operation::Name {
            choice,
            bad_description,
        } => {
            if choice < 2 && !bad_description {
                model.candidate = (model.raw, choice);
                Outcome::Ok
            } else {
                Outcome::Invalid
            }
        }
        Operation::Install { stale, approved } => {
            if !approved {
                return Outcome::Invalid;
            }
            if stale {
                return Outcome::Conflict;
            }
            let (version, choice) = model.candidate;
            if model.installed.insert(choice, version) != Some(version) {
                model.revision += 1;
            }
            Outcome::Ok
        }
        Operation::Remove { choice, stale } => {
            if stale {
                return Outcome::Conflict;
            }
            if model.installed.remove(&choice).is_some() {
                model.revision += 1;
            }
            Outcome::Ok
        }
        Operation::Reload { corrupt } => {
            if corrupt {
                Outcome::Json
            } else {
                Outcome::Ok
            }
        }
    }
}

fn check<T: std::fmt::Debug>(
    actual: &Result<T>,
    expected: &Outcome,
    step: usize,
    operation: &Operation,
    model: &DraftModel,
) {
    let matches = matches!(
        (expected, actual),
        (Outcome::Ok, Ok(_))
            | (Outcome::Invalid, Err(Error::Invalid(_)))
            | (Outcome::Integrity, Err(Error::Integrity))
            | (Outcome::Adapter, Err(Error::Adapter(_)))
            | (Outcome::Cancelled, Err(Error::Cancelled))
            | (Outcome::Conflict, Err(Error::Conflict))
            | (Outcome::Json, Err(Error::Json(_)))
    );
    assert!(
        matches,
        "step {step}: {operation:?}, {model:?}, expected {expected:?}, actual {actual:?}"
    );
}

fn body(version: u8) -> Vec<u8> {
    format!("# Draft {version}\nRead assets/version.bin\n").into_bytes()
}
fn name(choice: u8) -> &'static str {
    if choice == 0 { "research" } else { "copy" }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn draft_name_approval_and_reopen_histories(operations in prop::collection::vec(prop_oneof![
        5 => (0u8..4, prop_oneof![5 => Just(0u8), 1 => 1u8..5]).prop_map(|(version,fault)| Operation::Acquire { version, fault }),
        4 => (0u8..4, prop_oneof![5 => Just(false), 1 => Just(true)]).prop_map(|(choice,bad_description)| Operation::Name { choice, bad_description }),
        4 => (any::<bool>(), any::<bool>()).prop_map(|(stale,approved)| Operation::Install { stale, approved }),
        2 => (0u8..2, any::<bool>()).prop_map(|(choice,stale)| Operation::Remove { choice, stale }),
        2 => any::<bool>().prop_map(|corrupt| Operation::Reload { corrupt }),
    ], 1..25)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let fixture = Fixture::new().await;
            let (source, original) = url_tests::url_fixture(&fixture);
            let address = UrlSkill::try_new(original.url().replace("/research/SKILL.md", "/SKILL.md")).unwrap();
            let set = |version| {
                let mut rows = fixture.rows.lock().unwrap();
                rows.insert("/SKILL.md".into(), (200, body(version), None));
                rows.insert("/assets/version.bin".into(), (200, vec![version, 255, 0], None));
            };
            set(0);
            let mut draft = source.fetch_draft(&address, CancellationToken::new()).await.unwrap();
            let mut candidate = draft.finalize(Some("research"), None).unwrap().into_package();
            let mut model = DraftModel::default();
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path().join("managed");
            let saved = directory.path().join("draft.json");
            let invalid = directory.path().join("invalid.json");
            std::fs::write(&saved, serde_json::to_vec(&draft).unwrap()).unwrap();
            let mut store = SkillStore::try_new(&root).unwrap();
            for (step, operation) in operations.iter().enumerate() {
                let previous = std::fs::read(&saved).unwrap();
                let previous_revision = model.revision;
                let expected = advance(&mut model, operation);
                match *operation {
                    Operation::Acquire { version, fault } => {
                        set(version);
                        fixture.calls.lock().unwrap().clear();
                        let cancel = CancellationToken::new();
                        match fault {
                            1 => { fixture.rows.lock().unwrap().insert("/SKILL.md".into(), (200, vec![255], None)); },
                            2 => { fixture.rows.lock().unwrap().insert("/SKILL.md".into(), (200, b"Read assets/../outside".to_vec(), None)); },
                            3 => cancel.cancel(),
                            4 => { fixture.rows.lock().unwrap().insert("/assets/version.bin".into(), (500, vec![], None)); },
                            _ => {},
                        }
                        let result = source.fetch_draft(&address, cancel).await;
                        check(&result, &expected, step, operation, &model);
                        if fault == 3 { assert!(fixture.calls().is_empty()); }
                        if matches!(fault, 1 | 2) { assert_eq!(fixture.calls(), ["/SKILL.md"]); }
                        if let Ok(acquired) = result {
                            draft = acquired;
                            std::fs::write(&saved, serde_json::to_vec(&draft).unwrap()).unwrap();
                        }
                    },
                    Operation::Name { choice, bad_description } => {
                        let chosen = match choice { 0 | 1 => Some(name(choice)), 2 => None, _ => Some("../outside") };
                        let result = draft.finalize(chosen, bad_description.then_some(""));
                        check(&result, &expected, step, operation, &model);
                        if let Ok(finalized) = result { candidate = finalized.into_package(); }
                    },
                    Operation::Install { stale, approved } => {
                        let digest = if approved { candidate.digest() } else { "0".repeat(64) };
                        let result = ReviewedPackage::try_new(candidate.clone(), &digest)
                            .and_then(|reviewed| store.install(&reviewed, previous_revision + u64::from(stale)));
                        check(&result, &expected, step, operation, &model);
                    },
                    Operation::Remove { choice, stale } => {
                        let result = store.uninstall(name(choice), previous_revision + u64::from(stale));
                        check(&result, &expected, step, operation, &model);
                    },
                    Operation::Reload { corrupt } => {
                        if corrupt {
                            let mut wire = serde_json::to_value(&draft).unwrap(); wire["version"] = json!(2);
                            std::fs::write(&invalid, serde_json::to_vec(&wire).unwrap()).unwrap();
                        }
                        let result = UrlDraft::read_json(if corrupt { &invalid } else { &saved });
                        check(&result, &expected, step, operation, &model);
                        if let Ok(reloaded) = result { draft = reloaded; }
                        store = SkillStore::try_open(&root).unwrap();
                    },
                }
                if !matches!(expected, Outcome::Ok) { assert_eq!(std::fs::read(&saved).unwrap(), previous); }
                let reloaded = UrlDraft::read_json(&saved).unwrap();
                assert_eq!(reloaded.files()["SKILL.md"], body(model.raw));
                assert_eq!(reloaded.files()["assets/version.bin"], [model.raw, 255, 0]);
                assert_eq!(reloaded.address().url(), address.url());
                assert_eq!(candidate.name(), name(model.candidate.1));
                assert_eq!(candidate.files()["assets/version.bin"], [model.candidate.0, 255, 0]);
                let (revision, packages) = SkillStore::try_open(&root).unwrap().packages().unwrap();
                assert_eq!(revision, model.revision, "step {step}: {operation:?}, {model:?}");
                assert_eq!(packages.len(), model.installed.len());
                for (choice, version) in &model.installed {
                    let package = packages.iter().find(|p| p.name() == name(*choice)).unwrap();
                    let expected_root = format!("---\nname: {}\ndescription: Imported Markdown instructions.\n---\n{}", name(*choice), String::from_utf8(body(*version)).unwrap());
                    assert_eq!(package.files()["SKILL.md"], expected_root.as_bytes());
                    assert_eq!(package.files()["assets/version.bin"], [*version, 255, 0]);
                    assert_eq!(package.files().len(), 2);
                    assert_eq!(package.source().provider(), "url");
                    assert_eq!(package.source().identifier(), address.url());
                }
            }
        });
    }
}
