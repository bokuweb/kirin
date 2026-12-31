use crate::types::{MAX_JSON_DEPTH, bounded_json_depth, bounded_json_depth_at};
use crate::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub fn valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}
fn canonical_schema(schema: &mut Value) -> Result<()> {
    match schema {
        Value::Bool(_) => return Ok(()),
        Value::Object(_) => {}
        _ => return Err(Error::Invalid("schema must be object or boolean".into())),
    }
    let obj = schema.as_object_mut().expect("object");
    if let Some(required) = obj.get_mut("required") {
        let items = required
            .as_array_mut()
            .ok_or_else(|| Error::Invalid("schema required".into()))?;
        let mut names = BTreeSet::new();
        for item in items.iter() {
            let s = item
                .as_str()
                .ok_or_else(|| Error::Invalid("schema required name".into()))?;
            if !names.insert(s.to_owned()) {
                return Err(Error::Invalid("duplicate required name".into()));
            }
        }
        *items = names.into_iter().map(Value::String).collect();
    } else if obj.get("type") == Some(&json!("object")) {
        obj.insert("required".into(), json!([]));
    }
    for (key, value) in obj.iter_mut() {
        match key.as_str() {
            "$defs" | "definitions" | "dependentSchemas" | "patternProperties" | "properties" => {
                if let Some(map) = value.as_object_mut() {
                    for v in map.values_mut() {
                        canonical_schema(v)?;
                    }
                }
            }
            "allOf" | "anyOf" | "oneOf" | "prefixItems" => {
                if let Some(items) = value.as_array_mut() {
                    for v in items {
                        canonical_schema(v)?;
                    }
                }
            }
            "additionalProperties"
            | "items"
            | "not"
            | "if"
            | "then"
            | "else"
            | "contains"
            | "propertyNames"
            | "unevaluatedItems"
            | "unevaluatedProperties" => canonical_schema(value)?,
            _ => {}
        }
    }
    Ok(())
}
/// Normalize one validated definition without resolving references to other tools.
/// Use `canonical_catalog` when admitting a complete catalog.
pub fn canonical_tool_definition(instance: ToolSpec) -> Result<ToolSpec> {
    let mut tool = instance.to_data();
    canonical_schema(&mut tool.input_schema)?;
    if let Some(output) = &mut tool.output_schema {
        canonical_schema(output)?;
    }
    ToolSpec::try_new(tool)
}
pub fn canonical_catalog(tools: Vec<ToolSpec>) -> Result<Vec<ToolSpec>> {
    let mut names = BTreeSet::new();
    let mut tools = tools
        .into_iter()
        .map(|tool| {
            if !names.insert(tool.name.clone()) {
                return Err(Error::Invalid("tool catalog".into()));
            }
            canonical_tool_definition(tool)
        })
        .collect::<Result<Vec<_>>>()?;
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    for tool in &tools {
        if let ToolPolicy::Mutation { verification, .. } = &tool.policy
            && !tools
                .iter()
                .any(|t| t.name == verification.tool && t.policy.read_only() && !t.local)
        {
            return Err(Error::Invalid(
                "verification must reference a hosted read tool".into(),
            ));
        }
    }
    Ok(tools)
}
pub fn validate_arguments(tool: &ToolSpec, args: &Value) -> Result<()> {
    if !args.is_object() {
        return Err(Error::Invalid("tool arguments must be object".into()));
    }
    if !bounded_json_depth(args) {
        return Err(Error::Invalid("tool arguments depth".into()));
    }
    let validator = jsonschema::validator_for(&tool.input_schema)
        .map_err(|_| Error::Invalid("tool schema".into()))?;
    if !validator.is_valid(args) {
        return Err(Error::Invalid(format!("arguments for {}", tool.name)));
    }
    Ok(())
}
pub fn validate_output(tool: &ToolSpec, result: &ToolResult) -> Result<()> {
    if result.is_error {
        return Ok(());
    }
    if let Some(schema) = &tool.output_schema {
        let data = result
            .value
            .as_ref()
            .or(result.structured_content.as_ref())
            .ok_or_else(|| Error::Invalid("structured tool output missing".into()))?;
        if !jsonschema::validator_for(schema)
            .map_err(|_| Error::Invalid("output schema".into()))?
            .is_valid(data)
        {
            return Err(Error::Invalid("tool output schema mismatch".into()));
        }
    }
    Ok(())
}
/// Resolve only explicit, single-key references. Ordinary literals are preserved.
pub fn bind_value(value: &Value, args: &Value, result: Option<&Value>) -> Result<Value> {
    bind_at_depth(value, args, result, 0, &mut None)
}

// One template can reference the same large payload many times. Limit the
// copies before allocating them. ToolCall still checks the complete encoding,
// including template literals, keys and punctuation.
pub(crate) fn bind_with_reference_budget(
    value: &Value,
    args: &Value,
    result: Option<&Value>,
    bytes: usize,
) -> Result<Value> {
    bind_at_depth(value, args, result, 0, &mut Some(bytes))
}

pub(crate) fn check_bound_value(
    bound: &Value,
    depth: usize,
    remaining: &mut Option<usize>,
) -> Result<()> {
    if !bounded_json_depth_at(bound, depth) {
        return Err(Error::Invalid("verification binding depth".into()));
    }
    if let Some(bytes) = remaining {
        *bytes = remaining_json_bytes(bound, *bytes)
            .ok_or_else(|| Error::Invalid("verification binding size".into()))?;
    }
    Ok(())
}

fn bind_at_depth(
    value: &Value,
    args: &Value,
    result: Option<&Value>,
    depth: usize,
    remaining: &mut Option<usize>,
) -> Result<Value> {
    if depth > MAX_JSON_DEPTH {
        return Err(Error::Invalid("verification binding depth".into()));
    }
    if let Some(obj) = value.as_object() {
        if obj.len() == 1 {
            for (key, source) in [("$args", Some(args)), ("$result", result)] {
                if let Some(pointer) = obj.get(key) {
                    let pointer = pointer
                        .as_str()
                        .ok_or_else(|| Error::Invalid("binding pointer".into()))?;
                    let bound = source
                        .and_then(|s| s.pointer(pointer))
                        .ok_or_else(|| Error::Invalid("unresolved verification binding".into()))?;
                    check_bound_value(bound, depth, remaining)?;
                    return Ok(bound.clone());
                }
            }
        }
        return obj
            .iter()
            .map(|(k, v)| {
                Ok((
                    k.clone(),
                    bind_at_depth(v, args, result, depth + 1, remaining)?,
                ))
            })
            .collect::<Result<serde_json::Map<_, _>>>()
            .map(Value::Object);
    }
    if let Some(a) = value.as_array() {
        return a
            .iter()
            .map(|v| bind_at_depth(v, args, result, depth + 1, remaining))
            .collect::<Result<Vec<_>>>()
            .map(Value::Array);
    }
    Ok(value.clone())
}
pub(crate) fn validate_spec_data(tool: &ToolSpecData) -> Result<()> {
    if !valid_tool_name(&tool.name)
        || !tool.input_schema.is_object()
        || !bounded_json_depth(&tool.input_schema)
        || tool
            .output_schema
            .as_ref()
            .is_some_and(|v| !bounded_json_depth(v))
        || tool.input_schema.get("type").is_some_and(|v| v != "object")
    {
        return Err(Error::Invalid("tool spec".into()));
    }
    let mut input = tool.input_schema.clone();
    canonical_schema(&mut input)?;
    jsonschema::validator_for(&input).map_err(|_| Error::Invalid("input schema".into()))?;
    if let Some(output) = &tool.output_schema {
        let mut output = output.clone();
        canonical_schema(&mut output)?;
        jsonschema::validator_for(&output).map_err(|_| Error::Invalid("output schema".into()))?;
    }
    if let ToolPolicy::Mutation { verification, .. } = &tool.policy {
        verification.validate()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_references_share_one_encoded_byte_budget_before_cloning() {
        let args = json!({"id":"文\n"});
        let receipt = json!({"part":[true, null]});
        let template = json!({
            "nested":[{"$args":"/id"}, {"key":{"$result":"/part"}}],
            "again":{"$args":"/id"}
        });
        let bytes = 2 * serde_json::to_vec(&args["id"]).unwrap().len()
            + serde_json::to_vec(&receipt["part"]).unwrap().len();
        let bind = |limit| bind_with_reference_budget(&template, &args, Some(&receipt), limit);
        assert!(bind(bytes - 1).is_err());
        assert_eq!(
            bind(bytes).unwrap(),
            bind_value(&template, &args, Some(&receipt)).unwrap()
        );
    }
}
