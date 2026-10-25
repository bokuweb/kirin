#![cfg(unix)]
use kirin_core::{Scope, ScopeData, ToolCall};
use kirin_spill::{LocalSpillStore, SpillRef, SpillRequest, SpillStore};
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt};

fn request(session: &str, text: &str) -> SpillRequest {
    SpillRequest::try_new(
        Scope::try_new(ScopeData {
            principal: "p".into(),
            tenant: "t".into(),
            session: session.into(),
        })
        .unwrap(),
        ToolCall::try_call("call", "web_fetch", json!({})).unwrap(),
        text.into(),
    )
    .unwrap()
}
#[tokio::test]
async fn preserves_full_utf8_with_distinct_private_artifacts_and_namespaces() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalSpillStore::try_new(dir.path().join("spills")).unwrap();
    let text = "first\n\0日本語 🦀\r\nlast";
    let a = store
        .save_text(&request("../../parent", text))
        .await
        .unwrap();
    let b = store
        .save_text(&request("../../parent", text))
        .await
        .unwrap();
    let c = store.save_text(&request("other", text)).await.unwrap();
    assert_ne!(a.locator(), b.locator());
    assert_ne!(
        std::path::Path::new(a.locator()).parent(),
        std::path::Path::new(c.locator()).parent()
    );
    for saved in [a, b, c] {
        assert_eq!(fs::read(saved.locator()).unwrap(), text.as_bytes());
        assert_eq!(saved.bytes(), text.len());
        assert_eq!(
            fs::metadata(saved.locator()).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let parent = std::path::Path::new(saved.locator()).parent().unwrap();
        assert_eq!(
            fs::metadata(parent).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(parent.starts_with(store.root()));
    }
    assert_eq!(
        fs::metadata(store.root()).unwrap().permissions().mode() & 0o777,
        0o700
    );
}
#[test]
fn constructors_reject_unusable_roots_and_invalid_wire_references() {
    let dir = tempfile::tempdir().unwrap();
    assert!(LocalSpillStore::try_new("").is_err());
    fs::write(dir.path().join("file"), "keep").unwrap();
    assert!(LocalSpillStore::try_new(dir.path().join("file")).is_err());
    fs::create_dir(dir.path().join("public")).unwrap();
    fs::set_permissions(dir.path().join("public"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(LocalSpillStore::try_new(dir.path().join("public")).is_err());
    for value in [
        json!({"locator":"", "bytes":1,"retrieval_hint":"read"}),
        json!({"locator":"x\nsecret", "bytes":1,"retrieval_hint":"read"}),
        json!({"locator":"x", "bytes":16777217,"retrieval_hint":"read"}),
    ] {
        assert!(serde_json::from_value::<SpillRef>(value).is_err());
    }
}
#[tokio::test]
async fn rejects_symlink_roots_and_session_redirection_without_touching_target() {
    let dir = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(target.path(), dir.path().join("link")).unwrap();
    assert!(LocalSpillStore::try_new(dir.path().join("link")).is_err());
    let store = LocalSpillStore::try_new(dir.path().join("spills")).unwrap();
    let first = store.save_text(&request("s", "first")).await.unwrap();
    let session = std::path::Path::new(first.locator()).parent().unwrap();
    fs::remove_dir_all(session).unwrap();
    std::os::unix::fs::symlink(target.path(), session).unwrap();
    assert!(store.save_text(&request("s", "second")).await.is_err());
    assert_eq!(fs::read_dir(target.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn root_replacement_is_rejected_and_old_artifacts_remain_readable_after_drop() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("spills");
    let store = LocalSpillStore::try_new(&root).unwrap();
    let saved = store.save_text(&request("s", "old")).await.unwrap();
    fs::rename(&root, dir.path().join("moved")).unwrap();
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(store.save_text(&request("s", "new")).await.is_err());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    fs::remove_dir(&root).unwrap();
    fs::rename(dir.path().join("moved"), &root).unwrap();
    drop(store);
    let reopened = LocalSpillStore::try_new(&root).unwrap();
    assert_eq!(fs::read_to_string(saved.locator()).unwrap(), "old");
    assert!(reopened.save_text(&request("s", "new")).await.is_ok());
}

#[tokio::test]
async fn concurrent_same_session_writes_do_not_replace_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let store = std::sync::Arc::new(LocalSpillStore::try_new(dir.path().join("spills")).unwrap());
    let mut writes = vec![];
    for i in 0..12 {
        let store = store.clone();
        writes.push(tokio::spawn(async move {
            let text = format!("writer-{i}");
            (
                text.clone(),
                store.save_text(&request("s", &text)).await.unwrap(),
            )
        }));
    }
    let mut paths = std::collections::BTreeSet::new();
    for write in writes {
        let (text, saved) = write.await.unwrap();
        assert!(paths.insert(saved.locator().to_owned()));
        assert_eq!(fs::read_to_string(saved.locator()).unwrap(), text);
    }
}

use proptest::prelude::*;
#[derive(Clone, Debug)]
enum Op {
    Save(usize, String),
    Reopen,
    Public(usize, bool),
    Observe,
}
fn operations() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0usize..3, proptest::collection::vec(any::<char>(), 0..80))
            .prop_map(|(i, c)| Op::Save(i, c.into_iter().collect())),
        Just(Op::Reopen),
        (0usize..3, any::<bool>()).prop_map(|(i, b)| Op::Public(i, b)),
        Just(Op::Observe)
    ]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn stateful_storage_model(ops in proptest::collection::vec(operations(),1..25)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let dir=tempfile::tempdir().unwrap();
            let root=dir.path().join("spills");
            let mut store=LocalSpillStore::try_new(&root).unwrap();
            let mut public=[false;3];
            let mut directories=vec![];
            let mut model=std::collections::BTreeMap::new();
            for i in 0..3 {
                let mut input=request("same-session","seed");
                let mut data=input.owner().clone().into_data();
                // Same session, distinct principals/tenants must have distinct namespaces.
                data.principal=format!("p{}",i%2); data.tenant=format!("t{}",i/2);
                input=SpillRequest::try_new(Scope::try_new(data).unwrap(),input.call().clone(),"seed".into()).unwrap();
                let saved=store.save_text(&input).await.unwrap();
                directories.push(std::path::Path::new(saved.locator()).parent().unwrap().to_owned());
                model.insert(saved.locator().to_owned(),"seed".to_owned());
            }
            prop_assert_eq!(directories.iter().collect::<std::collections::BTreeSet<_>>().len(),3);
            for op in ops {
                match op {
                    Op::Save(i,text) => {
                        let mut input=request("same-session",&text);
                        let mut data=input.owner().clone().into_data();
                        data.principal=format!("p{}",i%2); data.tenant=format!("t{}",i/2);
                        input=SpillRequest::try_new(Scope::try_new(data).unwrap(),input.call().clone(),text.clone()).unwrap();
                        let saved=store.save_text(&input).await;
                        if public[i] { prop_assert!(saved.is_err()); }
                        else {
                            let saved=saved.unwrap();
                            prop_assert_eq!(saved.bytes(),text.len());
                            prop_assert_eq!(std::path::Path::new(saved.locator()).parent().unwrap(),&directories[i]);
                            prop_assert!(model.insert(saved.locator().to_owned(),text).is_none());
                        }
                    },
                    Op::Reopen => {drop(store);store=LocalSpillStore::try_new(&root).unwrap();},
                    Op::Public(i,b) => {fs::set_permissions(&directories[i],fs::Permissions::from_mode(if b {0o755} else {0o700})).unwrap();public[i]=b;},
                    Op::Observe => {},
                }
                // Every command (including rejected saves) preserves all prior snapshots.
                for (path,text) in &model { prop_assert_eq!(fs::read_to_string(path).unwrap(),text.as_str()); }
                let files:usize=directories.iter().map(|d|fs::read_dir(d).unwrap().count()).sum();
                prop_assert_eq!(files,model.len());
            }
            Ok(())
        })?;
    }
}
