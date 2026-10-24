use super::*;
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum Op {
    Register(usize, usize),
    Guard(usize, u8),
    Wrap(usize, u8),
    Pre(usize, u8),
    Restrict(usize, Option<u8>, Option<u8>),
    Remove(usize),
    Rebind(bool),
    Close(usize),
}
#[derive(Clone, Debug)]
enum Value {
    Tool(usize, String),
    Guard(u8, String),
    Wrapper(u8, String),
    Pre(u8, String),
    Filter(Option<u8>, Option<u8>),
}
#[derive(Clone, Debug)]
struct Record {
    scope: usize,
    live: bool,
    value: Value,
}
fn chain(scope: usize, parent: usize) -> Vec<usize> {
    match scope {
        0 => vec![0],
        3 => vec![0, parent, 3],
        _ => vec![0, scope],
    }
}
fn admits(records: &[Record], ancestry: &[usize], name: usize) -> bool {
    records
        .iter()
        .filter(|r| r.live && ancestry.contains(&r.scope))
        .all(|r| match r.value {
            Value::Filter(allow, deny) => {
                allow.is_none_or(|mask| mask & (1 << name) != 0)
                    && deny.is_none_or(|mask| mask & (1 << name) == 0)
            }
            _ => true,
        })
}
fn visible(records: &[Record], scope: usize, parent: usize) -> Vec<(usize, String)> {
    let ancestry = chain(scope, parent);
    let mut result: Vec<(usize, String)> = Vec::new();
    for layer in ancestry.iter().copied().filter(|s| *s != scope) {
        for record in records.iter().filter(|r| r.live && r.scope == layer) {
            if let Value::Tool(name, label) = &record.value {
                if let Some(old) = result.iter_mut().find(|(n, _)| n == name) {
                    old.1 = label.clone();
                } else {
                    result.push((*name, label.clone()));
                }
            }
        }
    }
    result.retain(|(name, _)| admits(records, &ancestry, *name));
    for record in records.iter().filter(|r| r.live && r.scope == scope) {
        if let Value::Tool(name, label) = &record.value {
            if let Some(old) = result.iter_mut().find(|(n, _)| n == name) {
                old.1 = label.clone();
            } else {
                result.push((*name, label.clone()));
            }
        }
    }
    result
}
fn names(mask: Option<u8>) -> Option<Vec<String>> {
    mask.map(|mask| {
        (0..4)
            .filter(|n| mask & (1 << n) != 0)
            .map(|n| format!("tool{n}"))
            .collect()
    })
}
struct ModelWrapper {
    kind: u8,
    label: String,
    trace: Arc<std::sync::Mutex<Vec<String>>>,
}
struct ModelPre {
    kind: u8,
    label: String,
    trace: Arc<std::sync::Mutex<Vec<String>>>,
}
#[async_trait::async_trait]
impl kirin_runtime::ToolPrePolicy for ModelPre {
    async fn decide(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: kirin_runtime::ToolPreNext<'_>,
    ) -> Result<kirin_runtime::ToolPreDecision> {
        use kirin_runtime::{ToolApprovalRequest, ToolPreDecision};
        self.trace.lock().unwrap().push(format!("{}+", self.label));
        let result = match self.kind {
            0 => next.run().await?,
            1 => ToolPreDecision::Deny(kirin_core::ToolDenial::try_new(self.label.clone())?),
            2 => ToolPreDecision::Cancel,
            _ => ToolPreDecision::Ask(ToolApprovalRequest::try_new(
                Some(kirin_core::ToolDenial::try_new(self.label.clone())?),
                Default::default(),
            )?),
        };
        self.trace.lock().unwrap().push(format!("{}-", self.label));
        Ok(result)
    }
}
#[async_trait::async_trait]
impl kirin_runtime::ToolMiddleware for ModelWrapper {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: kirin_runtime::ToolNext<'_>,
    ) -> Result<ToolResult> {
        self.trace.lock().unwrap().push(format!("{}+", self.label));
        let result = match self.kind {
            0 => next.run().await,
            1 => Ok(ToolResult::text(self.label.clone())),
            _ => Ok(ToolResult::error(self.label.clone())),
        };
        self.trace.lock().unwrap().push(format!("{}-", self.label));
        result
    }
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn histories_match_independent_capability_model(ops in prop::collection::vec(prop_oneof![
        4 => (0usize..4, 0u8..16).prop_map(|(s,m)| Op::Guard(s,m)),
        4 => (0usize..4, 0u8..3).prop_map(|(s,k)| Op::Wrap(s,k)),
        5 => (0usize..4, 0u8..4).prop_map(|(s,k)| Op::Pre(s,k)),
        4 => (0usize..4, 0usize..3).prop_map(|(s,n)| Op::Register(s,n)),
        4 => (0usize..4, prop::option::of(0u8..16), prop::option::of(0u8..16)).prop_map(|(s,a,d)| Op::Restrict(s,a,d)),
        3 => (0usize..24).prop_map(Op::Remove),
        2 => any::<bool>().prop_map(Op::Rebind),
        1 => (0usize..4).prop_map(Op::Close),
    ], 1..=32)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let runtime = ScopedRuntime::try_new(1, 0).unwrap();
            let registry = runtime.try_tool_registry(128).unwrap();
            let owners = ["", "a", "b", "child"].map(|n| runtime.try_scope(layer(n), 64).unwrap());
            let views = owners.each_ref().map(|o| registry.view(o).unwrap());
            let binding = runtime.topology().bind_parent(path("child"), path("a")).unwrap();
            let mut parent = 1;
            let mut closed = [false;4];
            let mut records: Vec<Record> = Vec::new();
            let mut receipts = Vec::new();
            let trace = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let setup = [Op::Register(0, 0), Op::Register(0, 1), Op::Register(0, 2)];
            for (step, op) in setup.iter().chain(ops.iter()).enumerate() {
                let label = format!("step {step} {op:?}; {records:?}");
                let before = runtime.topology().revision().unwrap();
                match *op {
                    Op::Register(scope, name) => {
                        let duplicate = records.iter().any(|r| r.live && r.scope == scope && matches!(r.value, Value::Tool(n, _) if n == name));
                        let source = backend(&format!("tool{name}"), &format!("body-{step}"));
                        let result = owners[scope].register_tool(&registry, source.definition.clone(), source);
                        if closed[scope] { assert!(matches!(result, Err(Error::Cancelled)), "{label}"); }
                        else if duplicate { assert!(matches!(result, Err(Error::Invalid(_))), "{label}"); }
                        else {
                            receipts.push(result.unwrap());
                            records.push(Record { scope, live: true, value: Value::Tool(name, format!("body-{step}")) });
                        }
                        if closed[scope] || duplicate { assert_eq!(runtime.topology().revision().unwrap(), before, "{label}"); }
                    }
                    Op::Guard(scope, mask) => {
                        let reason = format!("guard-{step}");
                        let returned = reason.clone();
                        let result = owners[scope].guard_tools(&registry, Arc::new(move |call: &ToolCall| {
                            (0..4).any(|n| mask & (1 << n) != 0 && call.name == format!("tool{n}")).then(|| kirin_core::ToolDenial::try_new(returned.clone()).unwrap())
                        }));
                        if closed[scope] {
                            assert!(matches!(result, Err(Error::Cancelled)), "{label}");
                            assert_eq!(runtime.topology().revision().unwrap(), before, "{label}");
                        } else {
                            receipts.push(result.unwrap());
                            records.push(Record {scope, live:true, value:Value::Guard(mask, reason)});
                        }
                    }
                    Op::Wrap(scope, kind) => {
                        let name = format!("wrapper-{step}");
                        let result = owners[scope].wrap_tools(&registry, Arc::new(ModelWrapper {kind, label:name.clone(), trace:trace.clone()}));
                        if closed[scope] {
                            assert!(matches!(result, Err(Error::Cancelled)), "{label}");
                            assert_eq!(runtime.topology().revision().unwrap(), before, "{label}");
                        } else {
                            receipts.push(result.unwrap());
                            records.push(Record {scope, live:true, value:Value::Wrapper(kind,name)});
                        }
                    }
                    Op::Pre(scope, kind) => {
                        let name=format!("pre-{step}");
                        let result=owners[scope].before_tools(&registry,Arc::new(ModelPre {kind,label:name.clone(),trace:trace.clone()}));
                        if closed[scope] {
                            assert!(matches!(result,Err(Error::Cancelled)),"{label}");
                            assert_eq!(runtime.topology().revision().unwrap(),before,"{label}");
                        } else {
                            receipts.push(result.unwrap());
                            records.push(Record {scope,live:true,value:Value::Pre(kind,name)});
                        }
                    }
                    Op::Restrict(scope, allow, deny) => {
                        let ancestry = chain(scope, parent);
                        let known = records.iter().filter_map(|r| match r.value {
                            Value::Tool(name, _) if r.live && r.scope != scope && ancestry.contains(&r.scope) => Some(name), _ => None,
                        }).collect::<Vec<_>>();
                        let invalid = scope == 0 || (0..4).any(|n| (allow.unwrap_or(0) | deny.unwrap_or(0)) & (1 << n) != 0 && !known.contains(&n));
                        let result = ToolRestriction::try_new(names(allow), names(deny)).and_then(|r| owners[scope].restrict_tools(&registry, r));
                        if allow.is_none() && deny.is_none() { assert!(matches!(result, Err(Error::Invalid(_))), "{label}"); }
                        else if closed[scope] { assert!(matches!(result, Err(Error::Cancelled)), "{label}"); }
                        else if invalid { assert!(matches!(result, Err(Error::Invalid(_))), "{label}"); }
                        else {
                            receipts.push(result.unwrap());
                            records.push(Record { scope, live: true, value: Value::Filter(allow, deny) });
                        }
                        if closed[scope] || invalid || allow.is_none() && deny.is_none() { assert_eq!(runtime.topology().revision().unwrap(), before, "{label}"); }
                    }
                    Op::Remove(index) => if let Some(receipt) = receipts.get(index) {
                        assert_eq!(receipt.dispose().unwrap(), records[index].live, "{label}");
                        records[index].live = false;
                    },
                    Op::Rebind(other) => {
                        let next = if other {2} else {1};
                        assert_eq!(binding.rebind(path(if other {"b"} else {"a"})).unwrap(), parent != next, "{label}");
                        parent = next;
                    }
                    Op::Close(scope) => {
                        owners[scope].dispose().await.unwrap();
                        closed[scope] = true;
                        for r in records.iter_mut().filter(|r| r.scope == scope) { r.live = false; }
                    }
                }
                for (scope, view) in views.iter().enumerate() {
                    let expected = visible(&records, scope, parent);
                    let catalog = view.catalog().await.unwrap();
                    assert_eq!(catalog.iter().map(|t| (t.name.clone(), t.description.clone())).collect::<Vec<_>>(), expected.iter().map(|(n,l)| (format!("tool{n}"), l.clone())).collect::<Vec<_>>(), "{label}, scope {scope}");
                    // Harness controls are not tool0..tool3, so every defined
                    // allow list masks them; deny-only lists leave them visible.
                    let controls = records.iter().filter(|r| r.live && chain(scope, parent).contains(&r.scope)).all(|r| !matches!(r.value, Value::Filter(Some(_), _)));
                    assert_eq!(view.control_visible(HarnessControl::ActivateSkill), controls, "{label}");
                    for tool in &catalog {
                        trace.lock().unwrap().clear();
                        let call = ToolCall::try_call("model", &tool.name, json!({})).unwrap();
                        let denial = chain(scope,parent).iter().find_map(|layer| records.iter().find_map(|r| {
                            match &r.value {
                                Value::Guard(mask,reason) if r.live && r.scope == *layer && (0..4).any(|n| mask & (1 << n) != 0 && tool.name == format!("tool{n}")) => Some(reason.clone()),
                                _ => None,
                            }
                        }));
                        let mut pre_entered=Vec::new();
                        let mut pre_rejection=None;
                        for r in records.iter().filter(|r|r.live && chain(scope,parent).contains(&r.scope)) {
                            if let Value::Pre(kind,name)=&r.value {
                                pre_entered.push(name.clone());
                                if *kind!=0 {pre_rejection=Some((*kind,name.clone()));break;}
                            }
                        }
                        let mut expected_trace=pre_entered.iter().map(|n|format!("{n}+")).chain(pre_entered.iter().rev().map(|n|format!("{n}-"))).collect::<Vec<_>>();
                        let result = view.execute_checked(tool, &call, CancellationToken::new()).await;
                        if let Some((kind,expected))=pre_rejection {
                            if kind==2 {assert!(matches!(result,Err(Error::ToolCancelledBeforeDispatch)),"{label}");}
                            else {assert!(matches!(result,Err(Error::ToolDenied(d)) if d.reason()==expected),"{label}");}
                            assert_eq!(*trace.lock().unwrap(),expected_trace,"{label}");
                        }
                        else if let Some(expected) = denial {
                            assert!(matches!(result, Err(Error::ToolDenied(d)) if d.reason() == expected), "{label}");
                            assert_eq!(*trace.lock().unwrap(),expected_trace, "{label}");
                        }
                        else {
                            // A separate logical sequence predicts visible order,
                            // the first short-circuit and the unwind trace.
                            let mut entered = Vec::new();
                            let mut text = expected.iter().find(|(n,_)| tool.name == format!("tool{n}")).unwrap().1.clone();
                            let mut is_error = false;
                            for r in records.iter().filter(|r| r.live && chain(scope,parent).contains(&r.scope)) {
                                if let Value::Wrapper(kind,name) = &r.value {
                                    entered.push(name.clone());
                                    if *kind != 0 { text = name.clone(); is_error = *kind == 2; break; }
                                }
                            }
                            expected_trace.extend(entered.iter().map(|n| format!("{n}+")).chain(entered.iter().rev().map(|n| format!("{n}-"))));
                            let actual = result.unwrap();
                            assert_eq!(actual.text_content(), text, "{label}");
                            assert_eq!(actual.is_error, is_error, "{label}");
                            assert_eq!(*trace.lock().unwrap(), expected_trace, "{label}");
                        }
                    }
                }
            }
        });
    }
}
