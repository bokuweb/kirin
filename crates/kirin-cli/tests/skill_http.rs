use std::process::Command;

#[test]
fn http_acquisition_commands_are_exposed_without_runtime_configuration() {
    for command in ["search-http", "fetch-http", "inspect-url", "fetch-url"] {
        let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["skills", command, "--help"])
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(output.status.success());
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(help.contains("--url"));
        if command == "fetch-http" {
            assert!(help.contains("--name"));
        }
    }
}

#[test]
fn http_acquisition_rejects_invalid_selectors_without_printing_a_bundle() {
    for args in [
        vec!["search-http", "--url", "http://127.0.0.1"],
        vec![
            "search-http",
            "--url",
            "https://skills.example.org",
            "--limit",
            "0",
        ],
        vec![
            "fetch-http",
            "--url",
            "https://skills.example.org",
            "--name",
            "../outside",
        ],
        vec![
            "fetch-http",
            "--url",
            "https://secret:credential@skills.example.org",
            "--name",
            "research",
        ],
        vec!["fetch-http", "--url", "https://skills.example.org"],
        vec!["inspect-url", "--url", "http://127.0.0.1/SKILL.md"],
        vec![
            "fetch-url",
            "--url",
            "https://secret:credential@skills.example.org/SKILL.md",
        ],
        vec!["fetch-url", "--url", "https://skills.example.org/a.txt"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .arg("skills")
            .args(&args)
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(!stderr.contains("secret:credential"));
        assert!(!stderr.contains("model configuration"));
    }
}
