use kirin_skill_index::{CachedIndex, IndexCache, IndexCatalog};
use serde_json::{Value, json};
use std::{
    process::Command,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

#[tokio::test]
async fn search_hub_reads_persisted_central_index_and_filters_before_limiting() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("index.sqlite");
    let cache = kirin_skill_cache::SqliteIndexCache::try_new(&db).unwrap();
    let catalog = IndexCatalog::try_from_remote(&serde_json::to_vec(&json!({"skills":[
        {"name":"other","identifier":"other","extra":{"provider":"other"}},
        {"name":"selected","identifier":"github/org/repo/selected","source":"github","trust_level":"builtin","extra":{"provider":"OpenAI"}},
        {"name":"invalid","identifier":"\n"}
    ]})).unwrap()).unwrap();
    cache
        .store(
            &CachedIndex::try_new(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs(),
                Arc::new(catalog),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let config = temp.path().join("sources.json");
    std::fs::write(
        &config,
        serde_json::to_vec(&json!({"hermes_index":{"cache_path":db},"lobehub":true})).unwrap(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
        .args(["skills", "search-hub", "--sources"])
        .arg(config)
        .args([
            "--provider",
            " OpenAI ",
            "--limit",
            "1",
            "--per-source-limit",
            "1",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["central_index"]["origin"], "fresh_cache");
    assert_eq!(report["central_index"]["accepted_entries"], 2);
    assert_eq!(report["central_index"]["rejected_entries"], 1);
    assert_eq!(report["entries"][0]["name"], "selected");
    assert_eq!(report["entries"][0]["trust_level"], "community");
    assert!(
        report["observations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["source"] == "lobehub" && o["outcome"]["status"] == "skipped")
    );
}

#[tokio::test]
async fn inspect_index_reopens_checked_locations_and_fetch_misses_never_acquire() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("index.sqlite");
    let cache = kirin_skill_cache::SqliteIndexCache::try_new(&db).unwrap();
    let catalog = IndexCatalog::try_from_remote(&serde_json::to_vec(&json!({"skills":[
        {"name":"research","identifier":"owner/repo/research","source":"skills.sh","repo":"Owner/Repo","path":"research/","resolved_github_id":"owner/repo/deep/research"},
        {"name":"metadata-only","identifier":"metadata-only"}
    ]})).unwrap()).unwrap();
    cache
        .store(
            &CachedIndex::try_new(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs(),
                Arc::new(catalog),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    drop(cache);
    let config = temp.path().join("sources.json");
    std::fs::write(
        &config,
        serde_json::to_vec(&json!({"hermes_index":{"cache_path":db}})).unwrap(),
    )
    .unwrap();
    for (id, found) in [("skills.sh/owner/repo/research", true), ("absent", false)] {
        let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["skills", "inspect-index", "--sources"])
            .arg(&config)
            .args(["--identifier", id])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["central_index"]["origin"], "fresh_cache");
        assert_eq!(!report["entry"].is_null(), found);
        if found {
            assert_eq!(
                report["entry"]["location"]["repository"]["repository"],
                "owner/repo"
            );
            assert_eq!(
                report["entry"]["location"]["resolved"]["path"],
                "deep/research"
            );
            assert_eq!(report["entry"]["metadata"]["trust_level"], "community");
        }
    }
    for id in ["absent", "metadata-only"] {
        let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["skills", "fetch-index", "--sources"])
            .arg(&config)
            .args(["--identifier", id])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("central index acquisition target")
        );
    }
    let restored = kirin_skill_cache::SqliteIndexCache::try_new(&db)
        .unwrap()
        .load()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.catalog().entries().len(), 2);
    assert_eq!(
        restored.catalog().entries()[0]
            .location()
            .unwrap()
            .resolved()
            .unwrap()
            .path(),
        "deep/research"
    );
}

#[test]
fn index_commands_validate_before_config_io() {
    for command in ["inspect-index", "fetch-index"] {
        for args in [
            vec!["--identifier", "bad\n"],
            vec!["--identifier", "id", "--timeout-ms", "0"],
        ] {
            let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
                .args([
                    "skills",
                    command,
                    "--sources",
                    "/nonexistent/kirin-sources.json",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains("invalid"), "{stderr}");
            assert!(!stderr.contains("No such file"), "{stderr}");
        }
    }
}
