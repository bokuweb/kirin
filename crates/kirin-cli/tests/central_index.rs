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
