use kirin_core::ToolSpec;
use kirin_tool_sdk::{PythonSdk, schema_to_python};
use serde_json::{Value, json};

fn wrap(mut value: Value, depth: usize) -> Value {
    for _ in 0..depth {
        value = json!({"type":"array", "items":value});
    }
    value
}
fn try_spec(
    name: &str,
    description: &str,
    input: Value,
    output: Option<Value>,
) -> kirin_core::Result<ToolSpec> {
    let mut data = ToolSpec::try_read(name, input)?.into_data();
    data.description = description.into();
    data.output_schema = output;
    ToolSpec::try_new(data)
}
fn spec(name: &str, description: &str, input: Value, output: Option<Value>) -> ToolSpec {
    try_spec(name, description, input, output).unwrap()
}
#[test]
fn actual_reference_python_schema_and_prompt_fixtures() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/python.json")).unwrap();
    for case in fixture["schemas"].as_array().unwrap() {
        let schema = case
            .get("schema_json")
            .and_then(Value::as_str)
            .map(|raw| serde_json::from_str(raw).unwrap())
            .unwrap_or_else(|| case["schema"].clone());
        assert_eq!(
            schema_to_python(&schema),
            case["expected"],
            "{}",
            case["name"]
        );
    }
    let mut admitted = 0;
    let mut rejected = 0;
    for case in fixture["prompts"].as_array().unwrap() {
        let mut tools = case["tools"].as_array().unwrap().clone();
        if let Some(raw) = case["output_json"].as_str() {
            tools[0]["output"] = serde_json::from_str(raw).unwrap();
        }
        if let Some(depth) = case["array_depth"].as_u64() {
            tools[0]["parameters"]["properties"]["deep"] = wrap(
                tools[0]["parameters"]["properties"]["deep"].take(),
                depth as usize,
            );
            tools[0]["output"]["properties"]["deep"] = wrap(
                tools[0]["output"]["properties"]["deep"].take(),
                depth as usize,
            );
        }
        if let Some(depth) = case["object_depth"].as_u64() {
            let mut node = tools[0]["parameters"]["properties"]["branch"].take();
            for _ in 0..depth {
                node = json!({"type":"object","properties":{"branch":node},"additionalProperties":false});
            }
            tools[0]["parameters"]["properties"]["branch"] = node;
        }
        let tools = tools
            .iter()
            .map(|tool| {
                try_spec(
                    tool["name"].as_str().unwrap(),
                    tool["description"].as_str().unwrap(),
                    tool["parameters"].clone(),
                    Some(tool["output"].clone()),
                )
            })
            .collect::<kirin_core::Result<Vec<_>>>();
        // These upstream fixtures exceed the checked domain's depth-64 limit.
        // Keep the golden data intact and require rejection before SDK creation.
        match case["name"].as_str().unwrap() {
            "array-nesting-cap" | "deep-object-class-cap-and-collisions" => {
                assert!(tools.is_err(), "{}", case["name"]);
                rejected += 1;
                continue;
            }
            _ => {}
        }
        let sdk = PythonSdk::try_new(tools.unwrap()).unwrap();
        assert_eq!(sdk.render(), case["expected"], "{}", case["name"]);
        admitted += 1;
    }
    assert_eq!((admitted, rejected), (8, 2));
}
#[test]
fn schema_depth_boundary_preserves_checked_sdk_construction_and_roundtrip() {
    for output in [false, true] {
        for depth in [64, 65] {
            let schema = json!({"type":"object","properties":{
                "deep":wrap(json!({"type":"string"}), depth - 3)
            }});
            let mut data = ToolSpec::try_read("probe", json!({"type":"object"}))
                .unwrap()
                .into_data();
            if output {
                data.output_schema = Some(schema);
            } else {
                data.input_schema = schema;
            }
            let wire = serde_json::to_vec(&data).unwrap();
            let constructed = ToolSpec::try_new(data);
            let decoded = serde_json::from_slice::<ToolSpec>(&wire);
            assert_eq!(constructed.is_ok(), depth == 64, "output={output}");
            assert_eq!(decoded.is_ok(), depth == 64, "output={output}");
            if depth == 64 {
                let sdk = PythonSdk::try_new(vec![constructed.unwrap()]).unwrap();
                let restored = PythonSdk::try_new(vec![decoded.unwrap()]).unwrap();
                assert_eq!(sdk.render(), restored.render());
                assert!(sdk.render().contains(&format!(
                    "{}str{}",
                    "list[".repeat(61),
                    "]".repeat(61)
                )));
            }
        }
    }
}
#[test]
fn construction_checks_catalog_and_preserves_partial_visible_contracts() {
    let tool = spec("probe", "one", json!({"type":"object"}), None);
    assert!(PythonSdk::try_new(vec![tool.clone(), tool.clone()]).is_err());
    let sdk = PythonSdk::try_new(vec![tool.clone()]).unwrap();
    let mut data = tool.into_data();
    data.description = "two".into();
    let next = PythonSdk::try_new(vec![ToolSpec::try_new(data).unwrap()]).unwrap();
    assert_eq!(sdk.definitions()[0].description, "one");
    assert_eq!(next.definitions()[0].description, "two");
    assert!(sdk.render().contains("-> Any:"));
    assert!(
        PythonSdk::try_new(vec![spec("run_code", "", json!({}), None)])
            .unwrap()
            .definitions()
            .is_empty()
    );
}
#[test]
fn unsupported_nested_contracts_and_lossy_numbers_degrade_whole_type() {
    for schema in [
        json!({"type":"object","properties":{"x":{"type":"string","minLength":1}}}),
        json!({"type":"integer","const":9007199254740993u64}),
    ] {
        assert_eq!(schema_to_python(&schema), "Any");
        let sdk = PythonSdk::try_new(vec![spec(
            "probe",
            "",
            json!({"type":"object"}),
            Some(schema),
        )])
        .unwrap();
        assert!(
            sdk.render()
                .contains("async def probe(self, args: dict[str, Any]) -> Any: ...")
        );
        assert!(!sdk.render().contains("class Probe"));
    }
    assert_eq!(schema_to_python(&json!({"type":"string","enum":[]})), "Any");
}
#[test]
fn list_depth_is_bounded_but_union_and_object_walks_use_explicit_stacks() {
    assert_eq!(
        schema_to_python(&wrap(json!({"type":"string"}), 250)),
        format!("{}Any{}", "list[".repeat(180), "]".repeat(180))
    );
    let mut schema = json!({"type":"string"});
    for _ in 0..700 {
        schema = json!({"oneOf":[{"type":"null"},schema]});
    }
    assert_eq!(
        schema_to_python(&schema),
        format!("{}str", "None | ".repeat(700))
    );
}
