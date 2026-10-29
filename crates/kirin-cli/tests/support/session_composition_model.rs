use super::*;
use kirin_cli::SessionRegistration;
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum Command {
    Register(usize, usize),
    Dispose(usize),
    Drop(usize),
    Invalid,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        5 => (0usize..4, 0usize..8).prop_map(|(session, slot)| Command::Register(session, slot)),
        3 => (0usize..8).prop_map(Command::Dispose),
        2 => (0usize..8).prop_map(Command::Drop),
        1 => Just(Command::Invalid),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn independent_session_histories(capacity in 1usize..5, commands in prop::collection::vec(command(), 1..65)) {
        let executor = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        executor.block_on(async {
            let store = Arc::new(MemoryStore::default());
            let runtime = Runtime::try_new_scoped(host("alice"), store.clone(), capacity).unwrap();
            let tools = Arc::new(McpTools::default());
            let mut handles: [Option<SessionRegistration>; 8] = std::array::from_fn(|_| None);
            // The oracle stores logical command identities, not production keys,
            // pointers, locks or adapter objects.
            let mut visible = [None; 4];
            let mut receipts = [None; 8];
            for (step, command) in commands.iter().enumerate() {
                match *command {
                    Command::Register(session, slot) => {
                        let expected = if visible[session].is_some() { "conflict" }
                            else if visible.iter().flatten().count() == capacity { "full" }
                            else { "ok" };
                        let result = runtime.register_session(format!("s{session}"), tagged(&step.to_string()), tools.clone(), None);
                        match (expected, result) {
                            ("ok", Ok(registration)) => {
                                if let Some((old_session, old_id)) = receipts[slot]
                                    && visible[old_session] == Some(old_id) {
                                    visible[old_session] = None;
                                }
                                visible[session] = Some(step);
                                receipts[slot] = Some((session, step));
                                handles[slot] = Some(registration);
                            }
                            ("conflict", Err(Error::Conflict)) | ("full", Err(Error::Invalid(_))) => {}
                            (expected, result) => prop_assert!(false, "step {step} {command:?}: expected {expected}, got {:?}", result.err()),
                        }
                    }
                    Command::Dispose(slot) | Command::Drop(slot) => {
                        let removes = receipts[slot].is_some_and(|(session, id)| visible[session] == Some(id));
                        if let Some((session, _)) = receipts[slot].filter(|_| removes) { visible[session] = None; }
                        if matches!(command, Command::Drop(_)) {
                            drop(handles[slot].take());
                            receipts[slot] = None;
                        } else {
                            let result = handles[slot].as_ref().map(|h| h.dispose().unwrap()).unwrap_or(false);
                            prop_assert_eq!(result, removes, "step {} {:?}", step, command);
                        }
                    }
                    Command::Invalid => {
                        prop_assert!(matches!(runtime.register_session(String::new(), tagged("invalid"), tools.clone(), None), Err(Error::Invalid(_))));
                    }
                }
                // Observe through real admission, Engine, model and checkpoint store
                // after every operation, including rejected and stale operations.
                for (session, expected) in visible.iter().enumerate() {
                    let result = runtime.invoke(input(&format!("s{session}")), CancellationToken::new()).await;
                    match (expected, result) {
                        (Some(id), Ok(result)) => {
                            prop_assert_eq!(&result.output, &id.to_string(), "step {} {:?}, session {}", step, command, session);
                            let key = Scope::try_new(ScopeData { principal: "alice".into(), tenant: "team".into(), session: format!("s{session}") }).unwrap().key().unwrap();
                            let checkpoint = store.load(&key).await.unwrap().unwrap();
                            prop_assert!(matches!((checkpoint.messages.last()).map(Message::as_ref), Some(MessageData::Assistant { text, .. }) if text == &id.to_string()), "step {}: checkpoint answer", step);
                        }
                        (None, Err(Error::Invalid(_))) => {}
                        (expected, result) => prop_assert!(false, "step {step} {command:?}, session {session}: expected {expected:?}, got {result:?}"),
                    }
                }
            }
            runtime.shutdown().await.unwrap();
            for handle in handles.into_iter().flatten() { prop_assert!(!handle.dispose().unwrap()); }
            prop_assert!(matches!(runtime.invoke(input("s0"), CancellationToken::new()).await, Err(Error::Cancelled)));
            Ok(())
        })?;
    }
}
