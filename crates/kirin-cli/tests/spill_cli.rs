#![cfg(unix)]
use kirin_core::RunResult;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

#[tokio::test]
async fn executable_spills_mcp_text_searches_reads_after_restart_and_denies_foreign_session() {
    executable_spill_budget(false).await;
}
#[tokio::test]
async fn executable_token_budget_spills_mcp_text_and_retrieves_after_restart() {
    executable_spill_budget(true).await;
}
async fn executable_spill_budget(tokens: bool) {
    let step = Arc::new(AtomicUsize::new(0));
    let saved = Arc::new(Mutex::new(None::<String>));
    let app=axum::Router::new()
        .route("/nested",axum::routing::post(||async{
            axum::Json(json!({"choices":[{"message":{"content":format!("HEAD{}MIDDLE_MARKER{}TAIL","日🦀".repeat(500),"語🦀".repeat(500))}}]}))
        }))
        .route("/chat",axum::routing::post({let step=step.clone();let saved=saved.clone();move|axum::Json(request):axum::Json<Value>|{
            let step=step.clone();let saved=saved.clone();async move{
                let n=step.fetch_add(1,Ordering::SeqCst);
                assert!(request["tools"].as_array().unwrap().iter().any(|t|t["function"]["name"]=="spill_read"));
                assert!(request["tools"].as_array().unwrap().iter().any(|t|t["function"]["name"]=="spill_search"));
                let last=request["messages"].as_array().unwrap().iter().rev().find(|m|m["role"]=="tool");
                let call=match n {
                    0=>Some(("nested__kirin_run",json!({"session":"inner","prompt":"large"}))),
                    1=>{
                        let result:Value=serde_json::from_str(last.unwrap()["content"].as_str().unwrap()).unwrap();
                        let preview=result["content"][0]["text"].as_str().unwrap();
                        if tokens {
                            assert!(kirin_spill::estimate_text_tokens(preview)<=200);
                            assert!(preview.len()>640, "token budget must retain Unicode beyond the byte-mode cap");
                        } else { assert!(preview.len()<=640); }
                        assert!(!preview.contains("MIDDLE_MARKER"));
                        let locator=preview.split("Full formatted result stored at: ").nth(1).unwrap().split(". Use spill_read").next().unwrap().to_owned();
                        *saved.lock().unwrap()=Some(locator.clone());
                        Some(("spill_search",json!({"locator":locator,"query":"MIDDLE_MARKER"})))
                    },
                    4|7=>Some(("spill_search",json!({"locator":saved.lock().unwrap().clone().unwrap(),"query":"MIDDLE_MARKER"}))),
                    2|5=>{
                        let result:Value=serde_json::from_str(last.unwrap()["content"].as_str().unwrap()).unwrap();
                        let page:Value=serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
                        let start=page["hit"]["start"].as_u64().unwrap();
                        assert!(start>0);assert_eq!(page["hit"]["end"],start+"MIDDLE_MARKER".len() as u64);
                        assert!(page["next_offset"].as_u64().unwrap()<page["total_bytes"].as_u64().unwrap());
                        Some(("spill_read",json!({"locator":saved.lock().unwrap().clone().unwrap(),"offset":start,"limit":64})))
                    },
                    3|6=>{
                        let result:Value=serde_json::from_str(last.unwrap()["content"].as_str().unwrap()).unwrap();
                        let page:Value=serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
                        assert!(page["text"].as_str().unwrap().contains("MIDDLE_MARKER"));
                        assert!(page["next_offset"].as_u64().unwrap()<page["total_bytes"].as_u64().unwrap());None
                    },
                    8=>{
                        let result:Value=serde_json::from_str(last.unwrap()["content"].as_str().unwrap()).unwrap();
                        assert_eq!(result["isError"],true);assert!(!result.to_string().contains("MIDDLE_MARKER"));None
                    },
                    _=>panic!("unexpected model step {n}"),
                };
                axum::Json(json!({"choices":[{"message":match call {
                    Some((name,args))=>json!({"content":null,"tool_calls":[{"id":format!("call{n}"),"type":"function","function":{"name":name,"arguments":args.to_string()}}]}),
                    None=>json!({"content":"retrieved"})
                }}]}))
            }
        }}));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("nested.json");
    let config = dir.path().join("config.json");
    std::fs::write(&nested,serde_json::to_vec(&json!({"host":{"principal":"p","tenant":"t","system":"Help"},"model":{"endpoint":format!("http://{address}/nested"),"model":"test"},"state_dir":dir.path().join("inner"),"include_default_skill_roots":false})).unwrap()).unwrap();
    std::fs::write(&config,serde_json::to_vec(&json!({"host":{"principal":"p","tenant":"t","system":"Help"},"model":{"endpoint":format!("http://{address}/chat"),"model":"test"},"state_dir":dir.path().join("state"),"include_default_skill_roots":false,"spill":{"directory":dir.path().join("spills"),"max_inline_bytes":640},"mcp":[{"transport":"stdio","name":"nested","command":env!("CARGO_BIN_EXE_kirin"),"args":["mcp","--config",nested],"tools":{"kirin_run":{"kind":"read_only","poll":true}}}]})).unwrap()).unwrap();
    if tokens {
        let mut data: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
        let spill = data["spill"].as_object_mut().unwrap();
        spill.remove("max_inline_bytes");
        spill.insert("max_inline_tokens".into(), json!(200));
        std::fs::write(&config, serde_json::to_vec(&data).unwrap()).unwrap();
    }
    for session in ["s", "s", "foreign"] {
        let input = dir.path().join("input.json");
        std::fs::write(
            &input,
            json!({"session":session,"prompt":"continue"}).to_string(),
        )
        .unwrap();
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"))
                .args(["run", "--config"])
                .arg(&config)
                .arg("--input")
                .arg(input)
                .current_dir(dir.path())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let run: RunResult = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(run.output, "retrieved");
    }
    assert_eq!(step.load(Ordering::SeqCst), 9);
    let locator = saved.lock().unwrap().clone().unwrap();
    assert!(
        std::fs::read_to_string(locator)
            .unwrap()
            .contains("MIDDLE_MARKER")
    );
    server.abort();
}

#[tokio::test]
async fn invalid_token_settings_fail_before_storage_or_mcp_startup() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("spills");
    let marker = dir.path().join("mcp-started");
    let config = dir.path().join("config.json");
    for budget in [
        json!({}),
        json!({"max_inline_tokens":-1}),
        json!({"max_inline_tokens":1.5}),
        json!({"max_inline_tokens":9007199254740992u64}),
        json!({"max_inline_tokens":100,"max_inline_bytes":640}),
    ] {
        let mut spill = budget;
        spill["directory"] = json!(root);
        let data = json!({"host":{"principal":"p","tenant":"t","system":"Help"},
            "model":{"endpoint":"http://127.0.0.1:1/chat","model":"test"},
            "state_dir":dir.path().join("state"),"include_default_skill_roots":false,"spill":spill,
            "mcp":[{"transport":"stdio","name":"probe","command":"/usr/bin/touch","args":[marker],"tools":{}}]});
        std::fs::write(&config, serde_json::to_vec(&data).unwrap()).unwrap();
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"))
                .args(["task", "--config"])
                .arg(&config)
                .arg("hello")
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!output.status.success());
        assert!(!marker.exists());
        assert!(!root.exists());
        assert!(!dir.path().join("state").exists());
    }
}

#[tokio::test]
async fn invalid_spill_settings_and_permissions_fail_before_mcp_startup() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("public");
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    let marker = dir.path().join("mcp-started");
    let config = dir.path().join("config.json");
    for budget in [0, 640] {
        std::fs::write(&config,serde_json::to_vec(&json!({"host":{"principal":"p","tenant":"t","system":"Help"},"model":{"endpoint":"http://127.0.0.1:1/chat","model":"test"},"state_dir":dir.path().join("state"),"include_default_skill_roots":false,"spill":{"directory":root,"max_inline_bytes":budget},"mcp":[{"transport":"stdio","name":"probe","command":"/usr/bin/touch","args":[marker],"tools":{}}]})).unwrap()).unwrap();
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"))
                .args(["task", "--config"])
                .arg(&config)
                .arg("hello")
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!output.status.success());
        assert!(!marker.exists());
        assert!(!dir.path().join("state").exists());
        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(if budget == 0 {
                "spill inline byte budget"
            } else {
                "spill directory must be owned and mode 0700"
            })
        );
    }
}

#[tokio::test]
async fn startup_cleanup_is_nonblocking_joined_on_exit_and_can_be_disabled() {
    use kirin_core::{Scope, ScopeData, ToolCall};
    use kirin_spill::{LocalSpillStore, SpillRequest, SpillStore};
    use std::{
        fs::{File, FileTimes},
        path::Path,
        process::Stdio,
        time::{Duration, UNIX_EPOCH},
    };
    let calls = Arc::new(tokio::sync::Semaphore::new(0));
    let app = axum::Router::new().route(
        "/chat",
        axum::routing::post({
            let calls = calls.clone();
            move || {
                let calls = calls.clone();
                async move {
                    calls.add_permits(1);
                    axum::Json(json!({"choices":[{"message":{"content":"ok"}}]}))
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    for days in [None, Some(0), Some(1)] {
        let root = dir.path().join(format!("spill-{days:?}"));
        let store = LocalSpillStore::try_new(&root).unwrap();
        let request = SpillRequest::try_new(
            Scope::try_new(ScopeData {
                principal: "p".into(),
                tenant: "t".into(),
                session: "old".into(),
            })
            .unwrap(),
            ToolCall::try_call("c", "fetch", json!({})).unwrap(),
            "old bytes".into(),
        )
        .unwrap();
        let old = store.save_text(&request).await.unwrap();
        File::open(old.locator())
            .unwrap()
            .set_times(FileTimes::new().set_modified(UNIX_EPOCH))
            .unwrap();
        let fresh = store.save_text(&request).await.unwrap();
        let mut spill = json!({"directory":root,"max_inline_bytes":640});
        if let Some(days) = days {
            spill["cleanup_period_days"] = json!(days);
        }
        let config = dir.path().join("config.json");
        std::fs::write(&config,serde_json::to_vec(&json!({"host":{"principal":"p","tenant":"t","system":"Help"},"model":{"endpoint":format!("http://{address}/chat"),"model":"test"},"state_dir":dir.path().join(format!("state-{days:?}")),"include_default_skill_roots":false,"spill":spill})).unwrap()).unwrap();
        let lock = File::open(&root).unwrap();
        lock.lock().unwrap();
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["task", "--config"])
            .arg(&config)
            .arg("hello")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        // Model dispatch proves startup did not wait on the blocked sweep.
        tokio::time::timeout(Duration::from_secs(10), calls.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
        if days != Some(0) {
            assert!(
                tokio::time::timeout(Duration::from_millis(30), child.wait())
                    .await
                    .is_err()
            );
            assert!(Path::new(old.locator()).exists());
        } else {
            assert!(
                tokio::time::timeout(Duration::from_secs(10), child.wait())
                    .await
                    .unwrap()
                    .unwrap()
                    .success()
            );
        }
        lock.unlock().unwrap();
        let output = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(Path::new(old.locator()).exists(), days == Some(0));
        assert_eq!(
            std::fs::read_to_string(fresh.locator()).unwrap(),
            "old bytes"
        );
        assert!(root.exists());
    }
    server.abort();
}
