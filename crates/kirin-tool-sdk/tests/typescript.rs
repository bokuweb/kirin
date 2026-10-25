use kirin_core::{ToolSpec, ToolSpecData};
use kirin_tool_sdk::{ProgramFormat, TypeScriptSdk, schema_to_typescript};
use serde_json::{Value, json};

fn spec(name: &str, description: &str, input: Value, output: Option<Value>) -> ToolSpec {
    let mut data = ToolSpec::try_read(name, input).unwrap().into_data();
    data.description = description.into();
    data.output_schema = output;
    ToolSpec::try_new(data).unwrap()
}

#[test]
fn actual_reference_schema_and_prompt_fixtures() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/typescript.json")).unwrap();
    for case in fixture["schemas"].as_array().unwrap() {
        assert_eq!(
            schema_to_typescript(
                &case
                    .get("schema_json")
                    .and_then(Value::as_str)
                    .map(|raw| serde_json::from_str(raw).unwrap())
                    .unwrap_or_else(|| case["schema"].clone())
            ),
            case["expected"],
            "{}",
            case["name"]
        );
    }
    for case in fixture["prompts"].as_array().unwrap() {
        let tools = case["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| {
                spec(
                    tool["name"].as_str().unwrap(),
                    tool["description"].as_str().unwrap(),
                    tool["parameters"].clone(),
                    Some(tool["output"].clone()),
                )
            })
            .collect();
        let format = if case["format"] == "repl" {
            ProgramFormat::Repl
        } else {
            ProgramFormat::FunctionBody
        };
        let sdk = TypeScriptSdk::try_new(tools, format).unwrap();
        assert_eq!(sdk.render(), case["expected"], "{}", case["name"]);
    }
}

#[test]
fn checked_catalog_is_immutable_and_does_not_grant_dispatch() {
    let tool = spec(
        "probe",
        "one",
        json!({"type":"object"}),
        Some(json!({"type":"integer"})),
    );
    assert!(
        TypeScriptSdk::try_new(
            vec![tool.clone(), tool.clone()],
            ProgramFormat::FunctionBody
        )
        .is_err()
    );
    let sdk = TypeScriptSdk::try_new(vec![tool.clone()], ProgramFormat::FunctionBody).unwrap();
    let mut changed: ToolSpecData = tool.into_data();
    changed.description = "two".into();
    assert_eq!(sdk.definitions()[0].description, "one");
    assert!(!sdk.render().contains("/** two */"));
    let new = TypeScriptSdk::try_new(
        vec![ToolSpec::try_new(changed).unwrap()],
        ProgramFormat::Repl,
    )
    .unwrap();
    assert!(new.render().contains("/** two */"));
    let missing = TypeScriptSdk::try_new(
        vec![spec("legacy", "", json!({"type":"object"}), None)],
        ProgramFormat::Repl,
    )
    .unwrap();
    assert!(missing.render().contains("legacy: unknown;"));
    let outer = TypeScriptSdk::try_new(
        vec![spec("run_code", "", json!({"type":"object"}), None)],
        ProgramFormat::Repl,
    )
    .unwrap();
    assert!(outer.definitions().is_empty());
    assert!(outer.render().contains("interface ToolArgsMap {}"));
}

#[test]
fn unrenderable_constraint_degrades_the_whole_type() {
    for schema in [
        json!(false),
        json!({"type":"string","minLength":1}),
        json!({"type":"object","properties":{"ok":{"type":"integer"},"bad":{"$ref":"#"}}}),
    ] {
        assert_eq!(schema_to_typescript(&schema), "unknown");
    }
}

#[test]
fn iterative_rendering_handles_deep_schemas() {
    let mut schema = json!({"type":"string","enum":["a","b"]});
    for _ in 0..300 {
        schema = json!({"type":"array","items":schema});
    }
    let rendered = schema_to_typescript(&schema);
    assert_eq!(
        rendered,
        format!(
            "{}{}{}",
            "(".repeat(300),
            "\"a\" | \"b\"",
            ")[]".repeat(300)
        )
    );
}

#[test]
fn partial_visible_catalog_does_not_resolve_hidden_verification_tools() {
    use kirin_core::{ToolPolicy, Verification, VerificationData};
    let mut data = spec("mutate", "", json!({"type":"object"}), None).into_data();
    data.policy = ToolPolicy::Mutation {
        approval: true,
        verification: Verification::try_new(VerificationData {
            tool: "hidden_read".into(),
            arguments: json!({}),
            expected: [("/ok".into(), json!(true))].into(),
        })
        .unwrap(),
    };
    let sdk = TypeScriptSdk::try_new(
        vec![ToolSpec::try_new(data).unwrap()],
        ProgramFormat::FunctionBody,
    )
    .unwrap();
    assert_eq!(sdk.definitions().len(), 1);
    assert!(sdk.render().contains("mutate:"));
}

#[test]
fn integers_that_cannot_cross_the_javascript_number_boundary_are_unknown() {
    for value in [json!(9007199254740993u64), json!(-9007199254740993i64)] {
        assert_eq!(
            schema_to_typescript(&json!({"type":"integer", "const":value})),
            "unknown"
        );
    }
}

#[test]
fn wider_bash_constraints_cannot_advertise_an_invalid_example() {
    let sdk = TypeScriptSdk::try_new(
        vec![spec(
            "bash",
            "",
            json!({
                "type":"object", "properties":{"command":{"type":"string", "minLength":4}},
                "required":["command"]
            }),
            None,
        )],
        ProgramFormat::FunctionBody,
    )
    .unwrap();
    assert!(sdk.render().contains("bash: unknown;"));
    assert!(!sdk.render().contains("command: 'pwd'"));
}
