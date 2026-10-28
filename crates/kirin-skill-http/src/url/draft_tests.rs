use super::*;
use serde_json::json;

fn draft(url: &str, body: &str) -> UrlDraft {
    UrlDraft::try_new(
        UrlSkill::try_new(url).unwrap(),
        BTreeMap::from([("SKILL.md".into(), body.as_bytes().to_vec())]),
        vec![],
    )
    .unwrap()
}

#[test]
fn raw_drafts_require_explicit_checked_finalization() {
    let draft = draft(
        "https://skills.example.org/SKILL.md",
        "# Instructions\nRead carefully.\n",
    );
    assert_eq!(draft.suggested_name(), None);
    assert!(draft.finalize(None, None).is_err());
    for name in ["", "../escape", "Bad", "a_b", "a--b", "skill"] {
        assert!(draft.finalize(Some(name), None).is_err(), "{name}");
    }
    let fetched = draft.finalize(Some("research"), None).unwrap();
    assert_eq!(fetched.package().name(), "research");
    assert!(
        std::str::from_utf8(&fetched.package().files()["SKILL.md"])
            .unwrap()
            .ends_with("# Instructions\nRead carefully.\n")
    );
    assert_eq!(
        draft.files()["SKILL.md"],
        b"# Instructions\nRead carefully.\n"
    );
    assert_eq!(
        fetched.package().source().identifier(),
        draft.address().url()
    );
    let wire = serde_json::to_vec(&draft).unwrap();
    assert!(serde_json::from_slice::<SkillPackage>(&wire).is_err());
    let restored: UrlDraft = serde_json::from_slice(&wire).unwrap();
    assert_eq!(
        restored
            .finalize(Some("research"), None)
            .unwrap()
            .package()
            .digest(),
        fetched.package().digest()
    );
    assert_ne!(
        restored
            .finalize(Some("other"), None)
            .unwrap()
            .package()
            .digest(),
        fetched.package().digest()
    );
}

#[test]
fn slug_fallback_preserves_metadata_and_body_and_valid_sources_are_byte_exact() {
    let body = "\u{feff}---\r\ndescription: Research things\r\nallowed-tools: read\r\nmetadata:\r\n  custom: retained\r\n---\r\n# Body\r\nRead carefully.\r\n";
    for url in [
        "https://skills.example.org/research/SKILL.md",
        "https://skills.example.org/research.MD?raw=1",
    ] {
        let draft = draft(url, body);
        assert_eq!(draft.suggested_name().as_deref(), Some("research"));
        let fetched = draft.finalize(None, None).unwrap();
        let root = std::str::from_utf8(&fetched.package().files()["SKILL.md"]).unwrap();
        assert!(root.contains("custom: retained"));
        assert!(root.contains("allowed-tools: read"));
        assert!(root.ends_with("# Body\r\nRead carefully.\r\n"));
    }
    let body = "---\nname: declared\ndescription: Original\n---\nBody\n";
    let draft = draft("https://skills.example.org/url-name.md", body);
    assert_eq!(draft.suggested_name().as_deref(), Some("declared"));
    assert_eq!(
        draft.finalize(None, None).unwrap().package().files()["SKILL.md"],
        body.as_bytes()
    );
    let overridden = draft
        .finalize(Some("chosen"), Some("New description"))
        .unwrap();
    assert_eq!(overridden.package().name(), "chosen");
    assert!(
        std::str::from_utf8(&overridden.package().files()["SKILL.md"])
            .unwrap()
            .contains("New description")
    );
    assert!(draft.finalize(Some("chosen"), Some("")).is_err());
}

#[test]
fn draft_wire_revalidates_paths_limits_membership_and_duplicate_keys() {
    let draft = draft("https://skills.example.org/research.md", "Body");
    for (key, value) in [
        ("files", json!({"SKILL.md":[255]})),
        ("files", json!({"SKILL.md":[]})),
        ("files", json!({"SKILL.md":b"Body", "../outside":[]})),
        (
            "files",
            json!({"SKILL.md":b"Body", "assets/unadvertised":[]}),
        ),
        ("missing", json!(["../outside"])),
        ("missing", json!(["assets/unadvertised"])),
        ("version", json!(2)),
    ] {
        let mut wire = serde_json::to_value(&draft).unwrap();
        wire[key] = value;
        assert!(serde_json::from_value::<UrlDraft>(wire).is_err(), "{key}");
    }
    let wire = r#"{"version":1,"address":"https://skills.example.org/research.md","files":{"SKILL.md":[66],"SKILL.md":[67]},"missing":[]}"#;
    assert!(serde_json::from_str::<UrlDraft>(wire).is_err());
    for body in [
        " ",
        "---\nname: duplicate\nname: again\n---\nBody",
        "---\n[invalid\n---\nBody",
        "---\nname: x\n---\n",
    ] {
        let result = UrlDraft::try_new(
            draft.address().clone(),
            BTreeMap::from([("SKILL.md".into(), body.as_bytes().to_vec())]),
            vec![],
        );
        if let Ok(raw) = result {
            assert!(raw.finalize(Some("chosen"), None).is_err(), "{body}");
        }
    }
}

#[test]
fn shared_pinned_offline_naming_cases() {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/hermes_url.json")).unwrap();
    for case in cases["naming"].as_array().unwrap() {
        let body = case["body"].as_str().unwrap();
        let mut files = BTreeMap::from([("SKILL.md".into(), body.as_bytes().to_vec())]);
        if body.contains("assets/data.bin") {
            files.insert("assets/data.bin".into(), vec![0, 255, 42]);
        }
        let draft = UrlDraft::try_new(
            UrlSkill::try_new(case["url"].as_str().unwrap()).unwrap(),
            files.clone(),
            vec![],
        )
        .unwrap();
        assert_eq!(
            draft.suggested_name().as_deref(),
            case["kirin_suggestion"].as_str(),
            "{}",
            case["id"]
        );
        let result = draft.finalize(case["name"].as_str(), None);
        assert_eq!(
            result.is_ok(),
            case["kirin_ok"].as_bool().unwrap(),
            "{}: {result:?}",
            case["id"]
        );
        assert_eq!(draft.files(), &files, "{}", case["id"]);
        if let Ok(fetched) = result {
            assert_eq!(
                fetched.package().name(),
                case["hermes_name"].as_str().unwrap()
            );
            assert_eq!(
                fetched.package().source().identifier(),
                case["url"].as_str().unwrap()
            );
            if let Some(asset) = files.get("assets/data.bin") {
                assert_eq!(&fetched.package().files()["assets/data.bin"], asset);
            }
            assert!(fetched.package().files()["SKILL.md"].ends_with(b"Read `assets/data.bin`.\n"));
        }
    }
}

#[test]
fn raw_and_finalized_size_limits_and_bounded_regular_file_reader() {
    let address = UrlSkill::try_new("https://skills.example.org/SKILL.md").unwrap();
    let raw = UrlDraft::try_new(
        address.clone(),
        BTreeMap::from([("SKILL.md".into(), vec![b'x'; 24_000])]),
        vec![],
    )
    .unwrap();
    assert!(matches!(
        raw.finalize(Some("research"), None),
        Err(Error::Invalid(_))
    ));
    assert!(
        UrlDraft::try_new(
            address.clone(),
            BTreeMap::from([("SKILL.md".into(), vec![b'x'; 24_001])]),
            vec![]
        )
        .is_err()
    );
    let root = b"Use assets/a.bin assets/b.bin".to_vec();
    for total in [2_000_000, 2_000_001] {
        let files = BTreeMap::from([
            ("SKILL.md".into(), root.clone()),
            ("assets/a.bin".into(), vec![0; 1_000_000]),
            (
                "assets/b.bin".into(),
                vec![255; total - root.len() - 1_000_000],
            ),
        ]);
        assert_eq!(
            UrlDraft::try_new(address.clone(), files, vec![]).is_ok(),
            total == 2_000_000
        );
    }
    let raw = draft("https://skills.example.org/research.md", "Body");
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("draft.json");
    let wire = serde_json::to_vec(&raw).unwrap();
    std::fs::write(&path, &wire).unwrap();
    assert_eq!(UrlDraft::read_json(&path).unwrap().files(), raw.files());
    assert!(matches!(
        UrlDraft::read_json(directory.path()),
        Err(Error::Integrity)
    ));
    #[cfg(unix)]
    {
        let link = directory.path().join("link.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(matches!(UrlDraft::read_json(link), Err(Error::Integrity)));
    }
    let mut padded = wire;
    padded.resize(8_100_000, b' ');
    std::fs::write(&path, &padded).unwrap();
    assert!(UrlDraft::read_json(&path).is_ok());
    padded.push(b' ');
    std::fs::write(&path, padded).unwrap();
    assert!(matches!(UrlDraft::read_json(path), Err(Error::Integrity)));
}
