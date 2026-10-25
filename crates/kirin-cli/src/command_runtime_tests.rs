use super::*;
use async_trait::async_trait;
use kirin_cli::InvocationData;
use kirin_core::*;
use kirin_store::MemoryStore;
use std::{future::pending, time::Duration};
use tokio::sync::Notify;

struct Blocked(Notify, bool);
#[cfg(unix)]
#[tokio::test]
async fn failed_startup_joins_already_started_spill_cleanup() {
    use kirin_spill::{LocalSpillStore, SpillRequest, SpillStore};
    use std::fs::{File, FileTimes};
    let dir = tempfile::tempdir().unwrap();
    let spill = dir.path().join("spill");
    let store = LocalSpillStore::try_new(&spill).unwrap();
    let saved = store
        .save_text(
            &SpillRequest::try_new(
                Scope::try_new(ScopeData {
                    principal: "p".into(),
                    tenant: "t".into(),
                    session: "s".into(),
                })
                .unwrap(),
                ToolCall::try_call("c", "fetch", serde_json::json!({})).unwrap(),
                "expired output".into(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    File::open(saved.locator())
        .unwrap()
        .set_times(FileTimes::new().set_modified(std::time::UNIX_EPOCH))
        .unwrap();
    let state = dir.path().join("state");
    std::fs::write(&state, "not a directory").unwrap();
    let config = dir.path().join("config.json");
    std::fs::write(
        &config,
        serde_json::to_vec(&serde_json::json!({
            "host":{"principal":"p","tenant":"t","system":"Help"},
            "model":{"endpoint":"http://127.0.0.1:1/chat","model":"test"},
            "include_default_skill_roots":false,
            "state_dir":state,
            "spill":{"directory":spill,"max_inline_bytes":640}
        }))
        .unwrap(),
    )
    .unwrap();
    let lock = File::open(&spill).unwrap();
    lock.lock().unwrap();
    let mut startup = Box::pin(CommandRuntime::try_new(config, false, false));
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut startup)
            .await
            .is_err()
    );
    assert!(std::path::Path::new(saved.locator()).exists());
    lock.unlock().unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(2), startup)
            .await
            .unwrap()
            .is_err()
    );
    assert!(!std::path::Path::new(saved.locator()).exists());
}
#[async_trait]
impl Model for Blocked {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        self.0.notify_one();
        assert!(!self.1, "model worker panic");
        pending().await
    }
}

#[tokio::test]
async fn command_owner_closes_runs_watchers_and_sources_on_success_error_and_abandonment() {
    for mode in 0..4 {
        let root = tempfile::tempdir().unwrap();
        let skill = root.path().join("skills/research");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: research\ndescription: Research\n---\nInvestigate",
        )
        .unwrap();
        let path = root.path().join("config.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "host":{"principal":"alice","tenant":"team","system":"Help"},
                "model":{"endpoint":"http://127.0.0.1:1/chat","model":"test"},
                "include_default_skill_roots":false,"skill_roots":[root.path().join("skills")],
                "state_dir":root.path().join("state")
            }))
            .unwrap(),
        )
        .unwrap();
        let config = ConfigFile::try_new(path.clone())
            .unwrap()
            .load()
            .await
            .unwrap();
        let skills = SkillHost::try_from_config(&config.config, true).unwrap();
        let source = skills.source();
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(source.catalog().len(), 1);
        let tools = Arc::new(
            ReloadableMcpTools::connect(config.mcp.clone(), CancellationToken::new())
                .await
                .unwrap(),
        );
        let watcher =
            McpWatcher::try_start(ConfigFile::try_new(path).unwrap(), tools.clone(), &config)
                .unwrap();
        let model = Arc::new(Blocked(Notify::new(), mode == 3));
        let runtime = Runtime::try_new(
            config.config.host,
            model.clone(),
            tools.clone(),
            Arc::new(MemoryStore::default()),
            Some(source.clone()),
        )
        .unwrap();
        let host = CommandRuntime::try_own(
            runtime.clone(),
            tools.clone(),
            skills,
            Some(watcher),
            CommandRuntime::try_owner().unwrap(),
        )
        .await
        .unwrap();
        drop(
            runtime
                .try_stream(
                    InvocationData {
                        session: "owned".into(),
                        prompt: Some("hello".into()),
                        ..Default::default()
                    },
                    CancellationToken::new(),
                )
                .unwrap(),
        );
        tokio::time::timeout(Duration::from_secs(5), model.0.notified())
            .await
            .unwrap();
        if mode == 2 {
            let mut command = Box::pin(host.execute(|_| pending()));
            assert!(
                tokio::time::timeout(Duration::from_millis(10), &mut command)
                    .await
                    .is_err()
            );
            drop(command);
            drop(host); // Fallback cleanup is owned after the command future disappears.
        } else {
            let result = host
                .execute(|_| async move {
                    if mode == 0 || mode == 3 {
                        Ok(std::process::ExitCode::SUCCESS)
                    } else {
                        Err(Error::Invalid("command failed".into()))
                    }
                })
                .await;
            if mode == 3 {
                assert!(matches!(result, Err(Error::Integrity)));
            } else if mode == 0 {
                assert!(result.unwrap() == std::process::ExitCode::SUCCESS);
            } else {
                assert!(matches!(result, Err(Error::Invalid(_))));
            }
            assert!(matches!(tools.catalog().await, Err(Error::Cancelled)));
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if matches!(tools.catalog().await, Err(Error::Cancelled)) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(!runtime.cancel("owned".into()).unwrap());
        if mode == 3 {
            assert!(matches!(runtime.shutdown().await, Err(Error::Integrity)));
        } else {
            runtime.shutdown().await.unwrap();
        }
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert!(source.catalog().is_empty());
    }
}
