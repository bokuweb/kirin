use kirin_skills::SkillCommand;
use proptest::prelude::*;

#[test]
fn command_keeps_the_original_prompt_and_literal_arguments() {
    let text = "/research\t 日本語 \"two words\" $(touch nope)\n/other $ARGUMENTS  ";
    let command = SkillCommand::try_new(text).unwrap();
    assert_eq!(command.name(), "research");
    assert_eq!(
        command.arguments(),
        "日本語 \"two words\" $(touch nope)\n/other $ARGUMENTS  "
    );
    assert_eq!(command.as_str(), text);
    let empty = SkillCommand::try_new("/research").unwrap();
    assert_eq!(empty.arguments(), "");
    assert_eq!(
        SkillCommand::try_new("/a\u{3000}内容").unwrap().arguments(),
        "内容"
    );
}

#[test]
fn invalid_names_and_oversized_commands_never_become_instances() {
    for text in [
        "",
        "/",
        "research",
        " /research",
        "/Research",
        "/-bad",
        "/bad-",
        "/bad--name",
        "/../secret",
        "/tmp/file",
        "//research",
        "/research\0arg",
        "/研究",
    ] {
        assert!(SkillCommand::try_new(text).is_err(), "accepted {text:?}");
    }
    assert!(SkillCommand::try_new(format!("/{}", "a".repeat(65))).is_err());
    let exact = format!("/a {}", "x".repeat(1_000_000 - 3));
    assert!(SkillCommand::try_new(&exact).is_ok());
    assert!(SkillCommand::try_new(format!("{exact}x")).is_err());
}

proptest! {
    #[test]
    fn admitted_commands_round_trip_without_expanding_arguments(
        name in "[a-z][a-z0-9]{0,30}",
        separator in prop::sample::select(vec![" ", "\t", "\n", "\u{3000}"]),
        arguments in ".{0,180}"
    ) {
        let text = format!("/{name}{separator}{arguments}");
        let command = SkillCommand::try_new(&text).unwrap();
        prop_assert_eq!(command.name(), name);
        prop_assert_eq!(command.arguments(), arguments.trim_start());
        prop_assert_eq!(command.as_str(), text);
    }
}
