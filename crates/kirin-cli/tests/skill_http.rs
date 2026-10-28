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
        if command == "fetch-url" {
            assert!(help.contains("--draft"));
        }
    }
}

#[test]
fn url_drafts_can_be_named_offline_without_provider_configuration() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("draft.json");
    let raw = b"# Instructions\nUse this offline.\n";
    let draft = serde_json::json!({
        "version": 1,
        "address": "https://skills.example.org/SKILL.md",
        "files": { "SKILL.md": raw.to_vec() },
        "missing": []
    });
    std::fs::write(&path, serde_json::to_vec(&draft).unwrap()).unwrap();
    let run = |name: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_kirin"));
        command
            .args(["skills", "name-url-draft", "--draft"])
            .arg(&path);
        if let Some(name) = name {
            command.args(["--name", name]);
        }
        command
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap()
    };
    for name in [None, Some("../outside"), Some("Bad_Name")] {
        let output = run(name);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
    let output = run(Some("research"));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let package: kirin_skill_store::SkillPackage = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(package.name(), "research");
    assert!(package.files()["SKILL.md"].ends_with(raw));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        serde_json::to_vec(&draft).unwrap()
    );

    // The bounded reader must reject a syntactically valid draft with trailing padding.
    let mut oversized = serde_json::to_vec(&draft).unwrap();
    oversized.resize(8_100_001, b' ');
    std::fs::write(&path, oversized).unwrap();
    let output = run(Some("research"));
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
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

#[test]
fn lobehub_commands_require_no_runtime_configuration_and_reject_invalid_inputs() {
    for command in ["search-lobehub", "inspect-lobehub", "fetch-lobehub"] {
        let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["skills", command, "--help"])
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(help.contains(if command == "search-lobehub" {
            "--query"
        } else {
            "--identifier"
        }));
    }
    for args in [
        vec!["search-lobehub", "--limit", "0"],
        vec!["fetch-lobehub", "--identifier", "../outside"],
        vec!["inspect-lobehub", "--identifier", "lobehub/a/b"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .arg("skills")
            .args(&args)
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("model configuration"));
    }
}

#[test]
fn browse_sh_commands_require_no_model_configuration_and_reject_invalid_arguments() {
    for command in ["search-browse-sh", "inspect-browse-sh", "fetch-browse-sh"] {
        let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["skills", command, "--help"])
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8(output.stdout).unwrap().contains(
            if command == "search-browse-sh" {
                "--query"
            } else {
                "--identifier"
            }
        ));
    }
    for args in [
        vec!["search-browse-sh", "--limit", "0"],
        vec!["fetch-browse-sh", "--identifier", "../outside"],
        vec!["inspect-browse-sh", "--identifier", "a%2fb"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .arg("skills")
            .args(&args)
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("model configuration"));
    }
}

#[test]
fn skills_sh_commands_require_no_model_configuration_and_reject_invalid_arguments() {
    for command in ["search-skills-sh", "fetch-skills-sh"] {
        let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["skills", command, "--help"])
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8(output.stdout).unwrap().contains(
            if command == "search-skills-sh" {
                "--query"
            } else {
                "--identifier"
            }
        ));
    }
    for args in [
        vec!["search-skills-sh", "--query", "tools", "--limit", "0"],
        vec!["search-skills-sh", "--query", ""],
        vec!["fetch-skills-sh", "--identifier", "a/b/../outside"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .arg("skills")
            .args(&args)
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("model configuration"));
    }
}

#[test]
fn clawhub_commands_require_no_model_configuration_and_reject_invalid_identifiers() {
    for command in ["inspect-clawhub", "fetch-clawhub"] {
        let help = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["skills", command, "--help"])
            .output()
            .unwrap();
        assert!(
            help.status.success(),
            "{}",
            String::from_utf8_lossy(&help.stderr)
        );
        assert!(
            String::from_utf8(help.stdout)
                .unwrap()
                .contains("--identifier")
        );
        let bad = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["skills", command, "--identifier", "owner/repo/skill"])
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(!bad.status.success());
        assert!(bad.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&bad.stderr).contains("model configuration"));
    }
}

#[test]
fn clawhub_discovery_commands_validate_limits_without_model_configuration() {
    for (command, flag) in [
        ("search-clawhub", "--query"),
        ("catalog-clawhub", "--max-items"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["skills", command, "--help"])
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8(output.stdout).unwrap().contains(flag));
    }
    for args in [
        vec!["search-clawhub", "--limit", "0"],
        vec!["search-clawhub", "--limit", "101"],
        vec!["search-clawhub", "--query", "invalid\nquery"],
        vec!["catalog-clawhub", "--max-items", "150001"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .arg("skills")
            .args(&args)
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("ClawHub"), "{args:?}: {error}");
        assert!(!error.contains("model configuration"));
    }
}

#[test]
fn clawhub_discovery_commands_reuse_a_checked_catalog_across_processes() {
    use kirin_skill_http::{
        CachedClawHubCatalog, ClawHubCatalog, ClawHubCatalogCache, ClawHubCatalogStop,
        ClawHubEntry, ClawHubSkill, ClawHubSource,
    };
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("catalog.sqlite");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let source = ClawHubSource::try_new(std::time::Duration::from_secs(30)).unwrap();
        let cache = kirin_skill_cache::SqliteClawHubCache::try_new(&path).unwrap();
        let entry = ClawHubEntry::try_new(
            ClawHubSkill::try_new("saved").unwrap(),
            "Saved".into(),
            String::new(),
            vec![],
        )
        .unwrap();
        let catalog = ClawHubCatalog::try_new(vec![entry], ClawHubCatalogStop::Exhausted).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        cache
            .store(
                &source.catalog_cache_key().unwrap(),
                &CachedClawHubCatalog::try_new(now, catalog).unwrap(),
            )
            .await
            .unwrap();
    });
    let sources = root.path().join("sources.json");
    std::fs::write(
        &sources,
        serde_json::to_vec(&serde_json::json!({
            "clawhub": true, "clawhub_catalog_cache": path,
        }))
        .unwrap(),
    )
    .unwrap();
    for command in ["catalog-clawhub", "search-clawhub", "search-hub"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_kirin"));
        child.args(["skills", command]);
        if command == "search-hub" {
            child.arg("--sources").arg(&sources);
        } else {
            child.arg("--catalog-cache").arg(&path);
        }
        let output = child
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        if command == "search-hub" {
            assert_eq!(json["entries"][0]["identifier"], "saved");
            assert_eq!(json["entries"][0]["source"], "clawhub");
            continue;
        }
        let entries = if command == "catalog-clawhub" {
            assert_eq!(json["stop"], "exhausted");
            &json["entries"]
        } else {
            &json
        };
        assert_eq!(entries[0]["address"], "saved");
    }
}

#[test]
fn clawhub_search_commands_reuse_query_rows_across_processes() {
    use kirin_skill_http::{
        CachedClawHubSearch, ClawHubCatalogCache, ClawHubEntry, ClawHubSearchKind, ClawHubSkill,
        ClawHubSource,
    };
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("queries.sqlite");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let source = ClawHubSource::try_new(std::time::Duration::from_secs(30)).unwrap();
        let cache = kirin_skill_cache::SqliteClawHubCache::try_new(&path).unwrap();
        let entry = ClawHubEntry::try_new(
            ClawHubSkill::try_new("saved").unwrap(),
            "Saved query".into(),
            String::new(),
            vec![],
        )
        .unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        // Seed only a query row: neither command can fall back to a saved catalog.
        cache
            .store_search(
                &source
                    .search_cache_key("notes", 2, ClawHubSearchKind::Catalog)
                    .unwrap(),
                &CachedClawHubSearch::try_new(now, vec![entry]).unwrap(),
            )
            .await
            .unwrap();
    });
    let sources = root.path().join("sources.json");
    std::fs::write(
        &sources,
        serde_json::to_vec(&serde_json::json!({
            "clawhub": true, "clawhub_catalog_cache": path,
        }))
        .unwrap(),
    )
    .unwrap();
    for command in ["search-clawhub", "search-hub"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_kirin"));
        child.args(["skills", command, "--query", "notes", "--limit", "2"]);
        if command == "search-hub" {
            child
                .args(["--per-source-limit", "2"])
                .arg("--sources")
                .arg(&sources);
        } else {
            child.arg("--catalog-cache").arg(&path);
        }
        let output = child
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        if command == "search-hub" {
            assert_eq!(json["entries"][0]["identifier"], "saved");
            assert_eq!(json["entries"][0]["source"], "clawhub");
        } else {
            assert_eq!(json[0]["address"], "saved");
            assert_eq!(json[0]["name"], "Saved query");
        }
    }
}

#[test]
fn clawhub_owner_enrichment_flags_and_limits_are_checked_before_networking() {
    let help = Command::new(env!("CARGO_BIN_EXE_kirin"))
        .args(["skills", "catalog-clawhub", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    for flag in ["--enrich-owners", "--owner-workers", "--owner-budget-ms"] {
        assert!(help.contains(flag), "missing {flag}");
    }
    for args in [
        vec!["--owner-workers", "2"],
        vec!["--owner-budget-ms", "1000"],
        vec!["--enrich-owners", "--owner-workers", "0"],
        vec!["--enrich-owners", "--owner-workers", "31"],
        vec!["--enrich-owners", "--owner-budget-ms", "0"],
        vec!["--enrich-owners", "--owner-budget-ms", "119001"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["skills", "catalog-clawhub"])
            .args(&args)
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert!(!String::from_utf8_lossy(&output.stderr).contains("model configuration"));
    }
}
