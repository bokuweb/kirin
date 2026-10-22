use kirin_core::*;

fn info(name: &str, display: &str, permitted: bool) -> SkillInfo {
    serde_json::from_value(serde_json::json!({
        "name": name, "display_name": display, "description": "test",
        "digest": digest(name), "user_invocable": permitted
    }))
    .unwrap()
}

#[test]
fn display_aliases_select_only_canonical_ids_and_preserve_original_input() {
    let catalog = vec![
        info("research", "調査_Équipe", true),
        info("review", "Review + Notes", true),
    ];
    let text = "/調査_ÉQUIPE /REVIEW_notes 日本語 !`literal`";
    let command = SkillCommand::try_new(text).unwrap();
    let selected = command.resolve(&catalog).unwrap();
    assert_eq!(selected.names(), ["research", "review"]);
    assert_eq!(selected.instruction(), "日本語 !`literal`");
    assert_eq!(serde_json::to_value(&command).unwrap(), text);
    assert_eq!(
        SkillCommand::try_new("/research")
            .unwrap()
            .resolve(&catalog)
            .unwrap()
            .names(),
        ["research"]
    );
}

#[test]
fn ambiguous_aliases_fail_closed_and_cannot_shadow_canonical_names_or_bypass_policy() {
    let catalog = vec![
        info("research", "Shared Name", true),
        info("review", "shared_name", true),
        info("private", "Secret", false),
    ];
    assert!(
        SkillCommand::try_new("/shared-name")
            .unwrap()
            .resolve(&catalog)
            .is_err()
    );
    assert!(
        SkillCommand::try_new("/secret")
            .unwrap()
            .resolve(&catalog)
            .is_err()
    );
    let selection = SkillCommand::try_new("/research /shared-name tail")
        .unwrap()
        .resolve(&catalog)
        .unwrap();
    assert_eq!(selection.names(), ["research"]);
    assert_eq!(selection.instruction(), "/shared-name tail");
    let catalog = vec![
        info("research", "Review", true),
        info("review", "Other", true),
    ];
    for catalog in [catalog.clone(), catalog.into_iter().rev().collect()] {
        assert_eq!(
            SkillCommand::try_new("/review")
                .unwrap()
                .resolve(&catalog)
                .unwrap()
                .names(),
            ["review"]
        );
    }
}

#[test]
fn invalid_display_metadata_is_rejected_during_construction_and_deserialization() {
    for display in [
        "",
        "---",
        "✨+ /",
        "bad\nname",
        "bad\0name",
        &"a".repeat(65),
        &"!".repeat(257),
    ] {
        let raw = serde_json::json!({"name":"research", "display_name":display,"description":"test","digest":digest("test")});
        assert!(
            serde_json::from_value::<SkillInfo>(raw.clone()).is_err(),
            "{display:?}"
        );
        let dto: SkillInfoData = serde_json::from_value(raw).unwrap();
        assert!(SkillInfo::try_new(dto).is_err(), "{display:?}");
    }
    let legacy: SkillInfo = serde_json::from_value(
        serde_json::json!({"name":"research","description":"test","digest":digest("test")}),
    )
    .unwrap();
    assert!(
        serde_json::to_value(legacy)
            .unwrap()
            .get("display_name")
            .is_none()
    );
}

#[test]
fn shared_display_fixtures_match_pinned_reference_and_resolve_without_changing_ids() {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/hermes_skill_display_names.json")).unwrap();
    for case in cases.as_array().unwrap() {
        let display = case["display"].as_str().unwrap();
        let slug = case["slug"].as_str().unwrap();
        assert_eq!(
            SkillCommand::slugify_display_name(display).unwrap(),
            slug,
            "{display}"
        );
        let selection = SkillCommand::try_new(format!("/{slug} tail"))
            .unwrap()
            .resolve(&[info("stable-id", display, true)])
            .unwrap();
        assert_eq!(selection.names(), ["stable-id"]);
        assert_eq!(selection.instruction(), "tail");
    }
}

mod properties {
    use super::*;
    use proptest::prelude::*;
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]
        #[test]
        fn catalog_order_never_changes_identity_or_policy(
            choices in prop::array::uniform6((0usize..6, any::<bool>())),
            reverse in any::<bool>(),
        ) {
            let displays = ["Café + Notes", "研究_手順", "Shared Name", "RESEARCH", "Greek Σ", "A-- B"];
            // Independently specified reference outputs, never production slugging.
            let aliases = ["café-notes", "研究-手順", "shared-name", "research", "greek-σ", "a-b"];
            let ids = ["research", "review", "three", "four", "five", "six"];
            let mut catalog: Vec<_> = choices.iter().enumerate().map(|(i, (alias, permitted))| info(ids[i], displays[*alias], *permitted)).collect();
            if reverse { catalog.reverse(); }
            for query in ids.iter().chain(aliases.iter()) {
                let canonical = ids.iter().enumerate().find(|(i, id)| *id == query && choices[*i].1).map(|(_, id)| *id);
                let matches: Vec<_> = choices.iter().enumerate().filter(|(_, (alias, permitted))| *permitted && aliases[*alias] == *query).map(|(i, _)| ids[i]).collect();
                let expected = canonical.or_else(|| if !ids.contains(query) && matches.len() == 1 { Some(matches[0]) } else { None });
                let result = SkillCommand::try_new(format!("/{query} literal")).unwrap().resolve(&catalog);
                match expected {
                    Some(id) => { let selected = result.unwrap(); prop_assert_eq!(selected.names(), &[id.to_owned()]); prop_assert_eq!(selected.instruction(), "literal"); }
                    None => prop_assert!(result.is_err()),
                }
            }
        }
    }
}

#[test]
fn display_and_command_bounds_are_unicode_scalar_counts() {
    let display = "研".repeat(64);
    let catalog = vec![info("research", &display, true)];
    assert_eq!(
        SkillCommand::try_new(format!("/{display}"))
            .unwrap()
            .resolve(&catalog)
            .unwrap()
            .names(),
        ["research"]
    );
    assert!(SkillCommand::try_new(format!("/{display}研")).is_err());
    assert!(SkillCommand::slugify_display_name(&format!("{display}研")).is_err());
    assert_eq!(
        SkillCommand::slugify_display_name(&format!("{}a", "!".repeat(255))).unwrap(),
        "a"
    );
    assert!(SkillCommand::slugify_display_name(&format!("{}a", "!".repeat(256))).is_err());
    // Alphabetic combining marks do not become callable command tokens.
    assert!(SkillCommand::try_new("/a\u{345}b").is_err());
}
