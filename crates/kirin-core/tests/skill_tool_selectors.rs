use kirin_core::*;
use proptest::prelude::*;

#[test]
fn selectors_preserve_literal_scope_and_validate_on_deserialization() {
    for (literal, name, scope) in [
        ("Read", "Read", None),
        ("Bash(cargo:*)", "Bash", Some("cargo:*")),
        ("Bash(git status:*)", "Bash", Some("git status:*")),
        ("Read(/tmp/日本語/**)", "Read", Some("/tmp/日本語/**")),
    ] {
        let selector = SkillToolSelector::try_new(literal).unwrap();
        assert_eq!(selector.as_str(), literal);
        assert_eq!(selector.tool_name(), name);
        assert_eq!(selector.scope(), scope);
        let wire = serde_json::to_string(&selector).unwrap();
        let replay: SkillToolSelector = serde_json::from_str(&wire).unwrap();
        assert_eq!(replay, selector);
    }
    for invalid in [
        "",
        "Bash()",
        "(cargo:*)",
        " Bash",
        "Bash ",
        "Bash(a)(b)",
        "Bash(a(b))",
        "Bash(a",
        "Bash(a)b",
        "Bash(a\nb)",
        "Read Write",
        "Bash( )",
    ] {
        assert!(SkillToolSelector::try_new(invalid).is_err(), "{invalid:?}");
        assert!(serde_json::from_value::<SkillToolSelector>(serde_json::json!(invalid)).is_err());
    }
    assert!(SkillToolSelector::try_new(format!("Bash({})", "a".repeat(1024))).is_err());
    assert!(!valid_tool_name("Bash(cargo:*)"));
}

#[test]
fn list_parser_splits_only_outside_scopes_and_rejects_partial_input() {
    let selectors =
        SkillToolSelector::parse_list("Bash(cargo:*)\tRead Bash(git status:*) Read").unwrap();
    assert_eq!(
        selectors
            .iter()
            .map(SkillToolSelector::as_str)
            .collect::<Vec<_>>(),
        ["Bash(cargo:*)", "Read", "Bash(git status:*)", "Read"]
    );
    assert!(SkillToolSelector::parse_list(" \t\n").unwrap().is_empty());
    for invalid in [
        "Read Bash(",
        "Read Bash(a(b))",
        "Read Bash(a)Write",
        "Read Bash(a\nb)",
    ] {
        assert!(
            SkillToolSelector::parse_list(invalid).is_err(),
            "{invalid:?}"
        );
    }
}

proptest! {
    #[test]
    fn arbitrary_input_cannot_produce_an_invalid_selector(value in any::<String>()) {
        if let Ok(selector) = SkillToolSelector::try_new(value.clone()) {
            prop_assert_eq!(selector.as_str(), value.as_str());
            prop_assert!(valid_tool_name(selector.tool_name()));
            prop_assert!(value.len() <= 1024);
            if let Some(scope) = selector.scope() {
                prop_assert!(!scope.trim().is_empty());
                prop_assert!(!scope.chars().any(|c| c.is_control() || matches!(c, '(' | ')')));
            }
            prop_assert_eq!(SkillToolSelector::parse_list(&value).unwrap(), vec![selector]);
        }
    }

    #[test]
    fn scoped_selector_round_trip_keeps_every_byte(
        name in "[A-Za-z][A-Za-z0-9_-]{0,31}",
        scope in "[a-zA-Z0-9/:*._ -]{1,96}",
    ) {
        prop_assume!(!scope.trim().is_empty());
        let literal = format!("{name}({scope})");
        let selector = SkillToolSelector::try_new(literal.clone()).unwrap();
        prop_assert_eq!(selector.tool_name(), name.as_str());
        prop_assert_eq!(selector.scope(), Some(scope.as_str()));
        let wire = serde_json::to_value(&selector).unwrap();
        prop_assert_eq!(wire.as_str(), Some(literal.as_str()));
        prop_assert_eq!(serde_json::from_value::<SkillToolSelector>(wire).unwrap(), selector);
        let list = SkillToolSelector::parse_list(&format!("Read {literal} Write")).unwrap();
        prop_assert_eq!(list[1].as_str(), literal);
    }
}
