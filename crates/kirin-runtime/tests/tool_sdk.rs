//! Sequential in-memory SDK/view histories. The oracle tracks registrations,
//! filtering and immutable captures; it does not call the production renderer.
use async_trait::async_trait;
use kirin_core::*;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use proptest::prelude::*;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
enum Command {
    Register(usize, bool),
    Dispose(usize),
    Restrict(bool),
    Capture(bool),
    Dispatch(bool),
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        4 => (0..2usize, any::<bool>()).prop_map(|(slot,version)| Command::Register(slot,version)),
        2 => (0..2usize).prop_map(Command::Dispose),
        2 => any::<bool>().prop_map(Command::Restrict),
        3 => any::<bool>().prop_map(Command::Capture),
        3 => any::<bool>().prop_map(Command::Dispatch),
    ]
}
struct Backend {
    definition: ToolSpec,
    calls: Arc<AtomicUsize>,
}
#[async_trait]
impl Toolbox for Backend {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![self.definition.clone()])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut result = ToolResult::text(&self.definition.description).into_data();
        result.value = Some(json!(self.definition.description));
        ToolResult::try_new(result)
    }
}
fn definition(slot: usize, version: bool) -> ToolSpec {
    let mut data = ToolSpec::try_read(
        "probe",
        json!({"type":"object", "additionalProperties":false}),
    )
    .unwrap()
    .into_data();
    data.description = format!("slot{slot}-v{version}");
    data.output_schema = Some(json!({"type":"string"}));
    ToolSpec::try_new(data).unwrap()
}
#[derive(Default, Debug)]
struct Model {
    registrations: [Option<bool>; 2],
    restricted: bool,
}
impl Model {
    fn visible(&self) -> Option<(usize, bool)> {
        self.registrations[1].map(|v| (1, v)).or_else(|| {
            if self.restricted {
                None
            } else {
                self.registrations[0].map(|v| (0, v))
            }
        })
    }
}
enum Sdk {
    TypeScript(TypeScriptSdk),
    Python(PythonSdk),
}
impl Sdk {
    fn definitions(&self) -> &[ToolSpec] {
        match self {
            Self::TypeScript(sdk) => sdk.definitions(),
            Self::Python(sdk) => sdk.definitions(),
        }
    }
}
fn assert_snapshot(sdk: &Sdk, expected: Option<(usize, bool)>) {
    assert_eq!(sdk.definitions().len(), usize::from(expected.is_some()));
    if let Some((slot, version)) = expected {
        let label = format!("slot{slot}-v{version}");
        assert_eq!(sdk.definitions()[0].description, label);
        assert_eq!(
            sdk.definitions()[0].output_schema,
            Some(json!({"type":"string"}))
        );
        match sdk {
            Sdk::TypeScript(sdk) => {
                assert!(sdk.render().contains(&format!("/** {label} */")));
                assert!(sdk.render().contains("probe: string;"));
            }
            Sdk::Python(sdk) => {
                assert!(sdk.render().contains(&format!("\"\"\"{label}\"\"\"")));
                assert!(
                    sdk.render()
                        .contains("async def probe(self, args: ProbeArgs) -> str:")
                );
            }
        }
    } else {
        match sdk {
            Sdk::TypeScript(sdk) => assert!(sdk.render().contains("interface ToolArgsMap {}")),
            Sdk::Python(sdk) => assert!(sdk.render().contains("class Tools(Protocol):\n    pass")),
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases:96, ..ProptestConfig::default() })]
    #[test]
    fn scoped_sdk_histories(commands in prop::collection::vec(command(),1..61)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let runtime = ScopedRuntime::try_new(1,0).unwrap();
            let registry = runtime.try_tool_registry(16).unwrap();
            let owners = [runtime.try_scope(SkillLayer::try_new(vec![]).unwrap(),128).unwrap(), runtime.try_scope(SkillLayer::try_new(vec!["child".into()]).unwrap(),128).unwrap()];
            let view = registry.view(&owners[1]).unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let mut model = Model::default();
            let mut receipts: [Option<ScopeRegistration>;2] = [None,None];
            let mut restriction: Option<ScopeRegistration> = None;
            let mut snapshots: Vec<(Sdk,Option<(usize,bool)>)> = vec![];
            for (step,command) in commands.iter().enumerate() {
                let before_calls = calls.load(Ordering::SeqCst);
                let mut expected_calls = before_calls;
                match *command {
                    Command::Register(slot, version) => {
                        let spec = definition(slot,version);
                        let result = owners[slot].register_tool(&registry,spec.clone(),Arc::new(Backend { definition:spec,calls:calls.clone() }));
                        if model.registrations[slot].is_some() { assert!(matches!(result,Err(Error::Invalid(_))), "step {step} {command:?}"); }
                        else { receipts[slot]=Some(result.unwrap()); model.registrations[slot]=Some(version); }
                    }
                    Command::Dispose(slot) => {
                        if let Some(receipt) = &receipts[slot] { assert_eq!(receipt.dispose().unwrap(),model.registrations[slot].is_some()); }
                        model.registrations[slot]=None;
                    }
                    Command::Restrict(enabled) => {
                        if let Some(old) = restriction.take() { old.dispose().unwrap(); }
                        model.restricted=false;
                        if enabled {
                            let result = owners[1].restrict_tools(&registry,ToolRestriction::try_new(None,Some(vec!["probe".into()])).unwrap());
                            if model.registrations[0].is_none() { assert!(matches!(result,Err(Error::Invalid(_))),"step {step} {command:?}"); }
                            else { restriction=Some(result.unwrap()); model.restricted=true; }
                        }
                    }
                    Command::Capture(python) => {
                        let sdk = if python { Sdk::Python(view.try_python_sdk().unwrap()) }
                            else { Sdk::TypeScript(view.try_typescript_sdk(ProgramFormat::FunctionBody).unwrap()) };
                        snapshots.push((sdk,model.visible()));
                    }
                    Command::Dispatch(checked) => {
                        if let Some((sdk,captured)) = snapshots.last()
                            && let Some(expected) = sdk.definitions().first() {
                            let call = ToolCall::try_call("replayed-id","probe",json!({})).unwrap();
                            let result = if checked { view.execute_checked(expected,&call,CancellationToken::new()).await }
                                else { view.execute(&call,CancellationToken::new()).await };
                            let current = model.visible();
                            if checked && current != *captured { assert!(matches!(result,Err(Error::ToolDefinitionChanged)),"step {step} {command:?}"); }
                            else if let Some((slot,version)) = current { assert_eq!(result.unwrap().value,Some(json!(format!("slot{slot}-v{version}")))); expected_calls += 1; }
                            else { assert!(matches!(result,Err(Error::ToolDefinitionChanged)),"step {step} {command:?}: {result:?}"); }
                        }
                    }
                }
                let current = Sdk::TypeScript(view.try_typescript_sdk(ProgramFormat::FunctionBody).unwrap());
                assert_snapshot(&current,model.visible());
                let current = Sdk::Python(view.try_python_sdk().unwrap());
                assert_snapshot(&current,model.visible());
                for (sdk,expected) in &snapshots { assert_snapshot(sdk,*expected); }
                assert_eq!(calls.load(Ordering::SeqCst),expected_calls,"step {step} {command:?}");
            }
        });
    }
}
