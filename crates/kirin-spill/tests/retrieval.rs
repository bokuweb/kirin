#![cfg(unix)]
use kirin_core::{Error, Scope, ScopeData, ToolCall};
use kirin_spill::{LocalSpillStore, SpillRead, SpillReader, SpillRequest, SpillStore};
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt};
fn owner(session: &str) -> Scope {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: session.into(),
    })
    .unwrap()
}
fn read(owner: Scope, locator: &str, offset: usize, limit: usize) -> SpillRead {
    SpillRead::try_new(owner, locator.into(), offset, limit).unwrap()
}
#[tokio::test]
async fn pages_round_trip_utf8_after_reopen_and_reject_foreign_identities() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("spill");
    let store = LocalSpillStore::try_new(&root).unwrap();
    let text = "日🦀a\n\0語\r\n".repeat(20);
    let saved = store
        .save_text(
            &SpillRequest::try_new(
                owner("s"),
                ToolCall::try_call("c", "fetch", json!({})).unwrap(),
                text.clone(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    drop(store);
    let store = LocalSpillStore::try_new(&root).unwrap();
    let mut offset = 0;
    let mut actual = String::new();
    loop {
        let page = store
            .read_text(&read(owner("s"), saved.locator(), offset, 5))
            .await
            .unwrap();
        assert_eq!(page.offset(), offset);
        assert_eq!(page.total_bytes(), text.len());
        actual.push_str(page.text());
        offset = page.next_offset();
        if page.is_eof() {
            break;
        }
        assert!(!page.text().is_empty());
    }
    assert_eq!(actual, text);
    assert!(
        store
            .read_text(&read(owner("s"), saved.locator(), 1, 8))
            .await
            .is_err()
    );
    assert!(
        store
            .read_text(&read(owner("s"), saved.locator(), text.len() + 1, 8))
            .await
            .is_err()
    );
    for field in ["principal", "tenant", "session"] {
        let mut data = owner("s").into_data();
        match field {
            "principal" => data.principal = "foreign".into(),
            "tenant" => data.tenant = "foreign".into(),
            _ => data.session = "foreign".into(),
        }
        assert!(
            store
                .read_text(&read(Scope::try_new(data).unwrap(), saved.locator(), 0, 8))
                .await
                .is_err()
        );
    }
    assert!(SpillRead::try_new(owner("s"), saved.locator().into(), 0, 3).is_err());
    assert!(SpillRead::try_new(owner("s"), saved.locator().into(), 0, 65537).is_err());
}
#[tokio::test]
async fn rejects_aliases_symlinks_hardlinks_public_files_and_replaced_roots() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("spill");
    let store = LocalSpillStore::try_new(&root).unwrap();
    let saved = store
        .save_text(
            &SpillRequest::try_new(
                owner("s"),
                ToolCall::try_call("c", "fetch", json!({})).unwrap(),
                "private".into(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let path = std::path::Path::new(saved.locator());
    let alias = path
        .parent()
        .unwrap()
        .join(".")
        .join(path.file_name().unwrap());
    assert!(
        store
            .read_text(&read(owner("s"), alias.to_str().unwrap(), 0, 8))
            .await
            .is_err()
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        store
            .read_text(&read(owner("s"), saved.locator(), 0, 8))
            .await
            .is_err()
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    let link = dir.path().join("hard");
    fs::hard_link(path, &link).unwrap();
    assert!(
        store
            .read_text(&read(owner("s"), saved.locator(), 0, 8))
            .await
            .is_err()
    );
    fs::remove_file(link).unwrap();
    let target = dir.path().join("target");
    fs::write(&target, "outside").unwrap();
    fs::remove_file(path).unwrap();
    std::os::unix::fs::symlink(&target, path).unwrap();
    assert!(
        store
            .read_text(&read(owner("s"), saved.locator(), 0, 8))
            .await
            .is_err()
    );
    fs::remove_file(path).unwrap();
    // The POSIX utility also works on platforms without a Rust mkfifoat wrapper.
    assert!(
        std::process::Command::new("mkfifo")
            .args(["-m", "600"])
            .arg(path)
            .status()
            .unwrap()
            .success()
    );
    let request = read(owner("s"), saved.locator(), 0, 8);
    let rejected =
        tokio::time::timeout(std::time::Duration::from_secs(2), store.read_text(&request)).await;
    if rejected.is_err() {
        // Unblock a regressed blocking open before failing, so Tokio can shut down.
        let _ = rustix::fs::open(
            path,
            rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::NONBLOCK,
            rustix::fs::Mode::empty(),
        );
    }
    let rejected = rejected.expect("FIFO must not block open");
    assert!(matches!(rejected, Err(Error::Invalid(_))));
    fs::rename(&root, dir.path().join("moved")).unwrap();
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(
        store.read_text(&request).await,
        Err(Error::Integrity)
    ));
    assert_eq!(fs::read_to_string(target).unwrap(), "outside");
}

use proptest::prelude::*;
#[derive(Clone, Debug)]
enum Op {
    Save(usize, String),
    Read(usize, usize, usize, usize),
    Public(usize, bool),
    Reopen,
}
fn ops() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0usize..3, proptest::collection::vec(any::<char>(), 0..40))
            .prop_map(|(owner, text)| Op::Save(owner, text.into_iter().collect())),
        (0usize..3, 0usize..3, 0usize..100, 4usize..20)
            .prop_map(|(reader, target, offset, limit)| Op::Read(reader, target, offset, limit)),
        (0usize..3, any::<bool>()).prop_map(|(owner, public)| Op::Public(owner, public)),
        Just(Op::Reopen)
    ]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn stateful_authorized_pages_match_retained_text_model(commands in proptest::collection::vec(ops(),1..25)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let dir=tempfile::tempdir().unwrap();let root=dir.path().join("spills");
            let mut store=LocalSpillStore::try_new(&root).unwrap();
            let owners=[owner("a"),owner("b"),owner("c")];
            let mut public=[false;3];let mut latest=Vec::new();let mut directories=Vec::new();
            // Model stores only immutable artifact content/owner and the latest handle.
            let mut history=Vec::new();
            for (i,owner) in owners.iter().enumerate() {
                let text="日a🦀seed".to_owned();
                let saved=store.save_text(&SpillRequest::try_new(owner.clone(),ToolCall::try_call("c","fetch",json!({})).unwrap(),text.clone()).unwrap()).await.unwrap();
                directories.push(std::path::Path::new(saved.locator()).parent().unwrap().to_owned());
                latest.push((saved.locator().to_owned(),text.clone()));history.push((i,saved.locator().to_owned(),text));
            }
            for (step,command) in commands.iter().enumerate() {
                match command {
                    Op::Save(i,text)=>{
                        let saved=store.save_text(&SpillRequest::try_new(owners[*i].clone(),ToolCall::try_call("c","fetch",json!({})).unwrap(),text.clone()).unwrap()).await;
                        prop_assert_eq!(saved.is_ok(),!public[*i],"step {}: {:?}", step, command);
                        if public[*i] {prop_assert!(matches!(&saved,Err(Error::Invalid(_))));}
                        if let Ok(saved)=saved {latest[*i]=(saved.locator().into(),text.clone());history.push((*i,saved.locator().into(),text.clone()));}
                    },
                    Op::Read(reader,target,offset,limit)=>{
                        let (locator,text)=&latest[*target];
                        let actual=store.read_text(&read(owners[*reader].clone(),locator,*offset,*limit)).await;
                        let allowed=reader==target && !public[*target] && *offset<=text.len() && text.is_char_boundary(*offset);
                        prop_assert_eq!(actual.is_ok(),allowed,"step {}: {:?}; actual={:?}", step, command, actual);
                        if !allowed {
                            if reader!=target || public[*target] || *offset>text.len() {
                                prop_assert!(matches!(&actual,Err(Error::Invalid(_))));
                            } else {prop_assert!(matches!(&actual,Err(Error::Integrity)));}
                        }
                        if allowed {
                            // Independent scalar fold, rather than production byte truncation.
                            let mut expected=String::new();let mut position=0;
                            for ch in text.chars() {
                                if position>=*offset {
                                    if expected.len()+ch.len_utf8()>*limit {break;}
                                    expected.push(ch);
                                }
                                position+=ch.len_utf8();
                            }
                            let page=actual.unwrap();prop_assert_eq!(page.text(),expected.as_str());
                            prop_assert_eq!(page.next_offset(),offset+expected.len());prop_assert_eq!(page.total_bytes(),text.len());
                        }
                    },
                    Op::Public(i,open)=>{fs::set_permissions(&directories[*i],fs::Permissions::from_mode(if *open {0o755}else{0o700})).unwrap();public[*i] = *open;},
                    Op::Reopen=>{drop(store);store=LocalSpillStore::try_new(&root).unwrap();},
                }
                // Compare every prior artifact after every command, including rejection.
                for (owner,locator,text) in &history {
                    let page=store.read_text(&read(owners[*owner].clone(),locator,0,65536)).await;
                    prop_assert_eq!(page.is_ok(),!public[*owner],"step {}: {:?}", step, command);
                    if let Ok(page)=page {prop_assert_eq!(page.text(),text.as_str());prop_assert!(page.is_eof());}
                    prop_assert_eq!(fs::read_to_string(locator).unwrap(),text.as_str());
                }
                let count:usize=directories.iter().map(|p|fs::read_dir(p).unwrap().count()).sum();
                prop_assert_eq!(count,history.len());
            }
            Ok(())
        })?;
    }
}

#[test]
fn rejects_invalid_pages_and_checked_config_wire_values() {
    use kirin_spill::{LocalSpillOptions, SpillPage};
    assert!(SpillPage::try_new("a".into(), usize::MAX, 4).is_err());
    assert!(SpillPage::try_new("".into(), 0, 1).is_err());
    assert!(SpillPage::try_new("x".repeat(65537), 0, 65537).is_err());
    assert!(SpillPage::try_new("ab".into(), 1, 2).is_err());
    for value in [
        json!({"directory":"x","max_inline_bytes":0}),
        json!({"directory":"x","max_inline_bytes":1048577}),
        json!({"directory":"","max_inline_bytes":640}),
        json!({"directory":"x","max_inline_bytes":640,"principal":"foreign"}),
    ] {
        assert!(serde_json::from_value::<LocalSpillOptions>(value).is_err());
    }
    let value = json!({"directory":"spill","max_inline_bytes":640});
    let options: LocalSpillOptions = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(options).unwrap(), value);
}
