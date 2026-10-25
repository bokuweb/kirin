use crate::ProgramFormat;
use kirin_core::ToolSpec;
use serde_json::{Map, Value};

const ANNOTATIONS: &[&str] = &["description", "title", "default", "examples"];
const CONSTRAINTS: &[&str] = &[
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "const",
];

// The SDK projects the reference's enforced subset. Kirin's schema validator
// accepts a wider dialect, so unsupported constraints must invalidate the whole
// projection instead of quietly advertising a weaker argument/output type.
pub(crate) fn supported(root: &Value) -> bool {
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        let Some(obj) = node.as_object() else {
            return false;
        };
        if ANNOTATIONS
            .iter()
            .filter_map(|key| obj.get(*key))
            .any(|v| !lossless(v))
        {
            return false;
        }
        if obj.keys().any(|key| {
            !ANNOTATIONS.contains(&key.as_str())
                && !CONSTRAINTS.contains(&key.as_str())
                && key != "type"
                && key != "oneOf"
        }) || ["description", "title"]
            .iter()
            .any(|key| obj.get(*key).is_some_and(|v| !v.is_string()))
        {
            return false;
        }
        if let Some(branches) = obj.get("oneOf") {
            let Some(branches) = branches.as_array() else {
                return false;
            };
            if branches.len() < 2
                || obj.contains_key("type")
                || CONSTRAINTS.iter().any(|key| obj.contains_key(*key))
            {
                return false;
            }
            pending.extend(branches);
            continue;
        }
        let Some(ty) = obj.get("type") else {
            if CONSTRAINTS.iter().any(|key| obj.contains_key(*key)) {
                return false;
            }
            continue;
        };
        let Some(ty) = ty.as_str() else {
            return false;
        };
        let allowed: &[&str] = match ty {
            "object" => &["properties", "required", "additionalProperties"],
            "array" => &["items"],
            "string" | "number" | "integer" | "boolean" | "null" => &["enum", "const"],
            _ => return false,
        };
        if CONSTRAINTS
            .iter()
            .any(|key| obj.contains_key(*key) && !allowed.contains(key))
        {
            return false;
        }
        match ty {
            "object" => {
                let properties = match obj.get("properties") {
                    Some(Value::Object(properties)) => Some(properties),
                    None => None,
                    _ => return false,
                };
                if let Some(properties) = properties {
                    pending.extend(properties.values());
                }
                if let Some(required) = obj.get("required") {
                    let Some(required) = required.as_array() else {
                        return false;
                    };
                    if required.iter().any(|name| {
                        name.as_str()
                            .is_none_or(|name| properties.is_none_or(|p| !p.contains_key(name)))
                    }) {
                        return false;
                    }
                }
                if obj
                    .get("additionalProperties")
                    .is_some_and(|value| !value.is_boolean())
                {
                    return false;
                }
            }
            "array" => {
                if let Some(items) = obj.get("items") {
                    pending.push(items);
                }
            }
            _ => {
                let valid_scalar = |v: &Value| match ty {
                    "string" => v.is_string(),
                    "boolean" => v.is_boolean(),
                    "null" => v.is_null(),
                    "number" | "integer" => {
                        lossless(v)
                            && v.as_f64().is_some_and(|n| {
                                n.is_finite()
                                    && !(n == 0.0 && n.is_sign_negative())
                                    && (ty != "integer" || n.fract() == 0.0)
                            })
                    }
                    _ => false,
                };
                let allowed = match obj.get("enum") {
                    Some(Value::Array(values))
                        if !values.is_empty() && values.iter().all(valid_scalar) =>
                    {
                        Some(values)
                    }
                    None => None,
                    _ => return false,
                };
                if let Some(value) = obj.get("const")
                    && (!valid_scalar(value)
                        || allowed
                            .is_some_and(|values| !values.iter().any(|v| scalar_equal(v, value))))
                {
                    return false;
                }
            }
        }
    }
    true
}
fn scalar_equal(a: &Value, b: &Value) -> bool {
    if a.is_number() && b.is_number() {
        a.as_f64() == b.as_f64()
    } else {
        a == b
    }
}
fn quote(s: &str) -> String {
    serde_json::to_string(s).expect("string serialization")
}
// JavaScript cannot losslessly represent all serde_json integer values. Do not
// publish a rounded literal as a contract. Float values already have f64 semantics.
fn lossless(root: &Value) -> bool {
    const MAX_SAFE: u64 = (1 << 53) - 1;
    let mut pending = vec![root];
    while let Some(value) = pending.pop() {
        match value {
            Value::Number(n) => {
                if n.as_u64().is_some_and(|n| n > MAX_SAFE)
                    || n.as_i64().is_some_and(|n| n.unsigned_abs() > MAX_SAFE)
                    || n.as_f64()
                        .is_some_and(|n| !n.is_finite() || (n == 0.0 && n.is_sign_negative()))
                {
                    return false;
                }
            }
            Value::Array(a) => pending.extend(a),
            Value::Object(o) => pending.extend(o.values()),
            _ => {}
        }
    }
    true
}
fn scalar(value: &Value) -> String {
    if let Some(number) = value.as_f64() {
        ryu_js::Buffer::new().format_finite(number).to_owned()
    } else {
        value.to_string()
    }
}

fn key(name: &str) -> String {
    let mut bytes = name.bytes();
    if bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_' || b == b'$')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
    {
        name.into()
    } else {
        quote(name)
    }
}
pub(crate) fn whitespace(c: char) -> bool {
    matches!(c, '\u{9}'..='\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}
fn doc(description: Option<&str>, indent: usize) -> Option<String> {
    let description = description.filter(|s| !s.is_empty())?;
    Some(format!(
        "{}/** {} */",
        "  ".repeat(indent),
        description
            .split(whitespace)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .replace("*/", "*\\/")
    ))
}
pub(crate) fn entries(properties: Option<&Map<String, Value>>) -> Vec<(&str, &Value)> {
    let mut entries: Vec<_> = properties
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.as_str(), v))
        .collect();
    // JSON objects stored in Rust are canonical-key sorted. Object.entries in
    // the reference additionally enumerates array-index keys before other keys.
    let index = |s: &str| {
        s.parse::<u32>()
            .ok()
            .filter(|&n| n != u32::MAX && n.to_string() == s)
    };
    entries.sort_by(|(a, _), (b, _)| match (index(a), index(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.cmp(b),
    });
    entries
}
enum Part {
    Text(String),
    Child(usize),
}
struct Document {
    parts: Vec<Part>,
    union: bool,
}
fn add(parts: Vec<Part>, arena: &mut Vec<Document>) -> usize {
    let union = parts.iter().any(|p| match p {
        Part::Text(s) => s.contains(['|', '&']),
        Part::Child(id) => arena[*id].union,
    });
    let id = arena.len();
    arena.push(Document { parts, union });
    id
}
enum Task<'a> {
    Visit(&'a Value, usize),
    Build(&'a Value, usize, usize),
}
fn project(schema: &Value, indent: usize) -> String {
    let mut tasks = vec![Task::Visit(schema, indent)];
    let mut arena = Vec::<Document>::new();
    let mut results = vec![];
    while let Some(task) = tasks.pop() {
        match task {
            Task::Visit(node, indent) => {
                let children: Vec<_> = if let Some(branches) = node["oneOf"].as_array() {
                    branches.iter().map(|child| (child, indent)).collect()
                } else if node["type"] == "array" {
                    node.get("items")
                        .map(|child| vec![(child, indent)])
                        .unwrap_or_default()
                } else if node["type"] == "object" {
                    entries(node["properties"].as_object())
                        .into_iter()
                        .map(|(_, child)| (child, indent + 1))
                        .collect()
                } else {
                    vec![]
                };
                tasks.push(Task::Build(node, indent, children.len()));
                tasks.extend(
                    children
                        .into_iter()
                        .rev()
                        .map(|(child, level)| Task::Visit(child, level)),
                );
            }
            Task::Build(node, indent, count) => {
                let children = results.split_off(results.len() - count);
                let mut parts = vec![];
                if node.get("oneOf").is_some() {
                    for (i, child) in children.iter().enumerate() {
                        if i > 0 {
                            parts.push(Part::Text(" | ".into()));
                        }
                        parts.push(Part::Child(*child));
                    }
                } else {
                    match node["type"].as_str() {
                        Some("array") => {
                            if let Some(&child) = children.first() {
                                if arena[child].union {
                                    parts.push(Part::Text("(".into()));
                                }
                                parts.push(Part::Child(child));
                                parts.push(Part::Text(
                                    if arena[child].union { ")[]" } else { "[]" }.into(),
                                ));
                            } else {
                                parts.push(Part::Text("JsonValue[]".into()));
                            }
                        }
                        Some("object") => {
                            let entries = entries(node["properties"].as_object());
                            let open = node["additionalProperties"] != false;
                            if entries.is_empty() {
                                parts.push(Part::Text(
                                    if open {
                                        "Record<string, JsonValue>"
                                    } else {
                                        "Record<string, never>"
                                    }
                                    .into(),
                                ));
                            } else {
                                parts.push(Part::Text("{".into()));
                                for ((name, prop), child) in entries.into_iter().zip(children) {
                                    if let Some(doc) = doc(prop["description"].as_str(), indent + 1)
                                    {
                                        parts.push(Part::Text(format!("\n{doc}")));
                                    }
                                    let required = node["required"]
                                        .as_array()
                                        .is_some_and(|names| names.iter().any(|n| n == name));
                                    parts.push(Part::Text(format!(
                                        "\n{}{}{}: ",
                                        "  ".repeat(indent + 1),
                                        key(name),
                                        if required { "" } else { "?" }
                                    )));
                                    parts.push(Part::Child(child));
                                    parts.push(Part::Text(";".into()));
                                }
                                parts.push(Part::Text(format!(
                                    "\n{}}}{}",
                                    "  ".repeat(indent),
                                    if open {
                                        " & Record<string, JsonValue>"
                                    } else {
                                        ""
                                    }
                                )));
                            }
                        }
                        Some(ty) => {
                            let text = if let Some(value) = node.get("const") {
                                scalar(value)
                            } else if let Some(values) = node["enum"].as_array() {
                                values.iter().map(scalar).collect::<Vec<_>>().join(" | ")
                            } else {
                                if ty == "integer" { "number" } else { ty }.into()
                            };
                            parts.push(Part::Text(text));
                        }
                        None => parts.push(Part::Text("JsonValue".into())),
                    }
                }
                results.push(add(parts, &mut arena));
            }
        }
    }
    let mut out = String::new();
    let mut pending: Vec<_> = arena[*results.last().expect("root document")]
        .parts
        .iter()
        .rev()
        .collect();
    while let Some(part) = pending.pop() {
        match part {
            Part::Text(s) => out.push_str(s),
            Part::Child(id) => pending.extend(arena[*id].parts.iter().rev()),
        }
    }
    out
}
/// Conservative, stack-safe projection of a raw JSON schema. Unsupported or
/// malformed schemas return `unknown` for the complete type.
pub fn schema_to_typescript(schema: &Value) -> String {
    if supported(schema) {
        project(schema, 0)
    } else {
        "unknown".into()
    }
}
fn schema_at(schema: &Value, indent: usize) -> String {
    if supported(schema) {
        project(schema, indent)
    } else {
        "unknown".into()
    }
}
fn bash_example(tools: &[ToolSpec], format: ProgramFormat) -> String {
    let Some(bash) = tools.iter().find(|t| t.name == "bash") else {
        return String::new();
    };
    let p = &bash.input_schema;
    if p["type"] != "object" || !supported(p) {
        return String::new();
    }
    let required = p["required"].as_array();
    if required.is_some_and(|names| {
        names
            .iter()
            .any(|name| name != "command" && name != "description")
    }) {
        return String::new();
    }
    let accepts = |schema: &Value, text: &str| {
        schema["type"] == "string"
            && schema.get("const").is_none_or(|v| v == text)
            && schema.get("enum").is_none_or(|v| {
                v.as_array()
                    .is_some_and(|values| values.iter().any(|v| v == text))
            })
    };
    let needs_description = required.is_some_and(|names| names.iter().any(|n| n == "description"));
    if !accepts(&p["properties"]["command"], "pwd")
        || (needs_description
            && !accepts(&p["properties"]["description"], "Show current directory"))
    {
        return String::new();
    }
    let description = if needs_description {
        "description: 'Show current directory', "
    } else {
        ""
    };
    let program = match format {
        ProgramFormat::FunctionBody => {
            format!("return await tools.bash({{ {description}command: 'pwd' }})")
        }
        ProgramFormat::Repl => {
            format!("console.log(await tools.bash({{ {description}command: 'pwd' }}))")
        }
    };
    format!(
        " When no separate `bash` schema is supplied, invoke a declared `bash` binding inside `run_code`:\n\n`run_code({{ code: \"{program}\", description: \"Show current directory\" }})`"
    )
}
pub(crate) fn render(tools: &[ToolSpec], format: ProgramFormat) -> String {
    let mut args = vec![];
    let mut outputs = vec![];
    for tool in tools {
        if let Some(doc) = doc(Some(&tool.description), 1) {
            args.push(doc);
        }
        args.push(format!(
            "  {}: {};",
            key(&tool.name),
            schema_at(&tool.input_schema, 1)
        ));
        outputs.push(format!(
            "  {}: {};",
            key(&tool.name),
            tool.output_schema
                .as_ref()
                .map_or_else(|| "unknown".into(), |s| schema_at(s, 1))
        ));
    }
    let map = |name: &str, members: Vec<String>| {
        if members.is_empty() {
            format!("interface {name} {{}}")
        } else {
            format!("interface {name} {{\n{}\n}}", members.join("\n"))
        }
    };
    let program = match format {
        ProgramFormat::FunctionBody => {
            "the body of an async TypeScript function (erasable syntax only — no `enum` or namespaces; type annotations are advisory, the code runs type-stripped)"
        }
        ProgramFormat::Repl => "the program to execute",
    };
    let output = match format {
        ProgramFormat::FunctionBody => {
            "Emit results with `return` and/or `console.log(...)`. Only what you print or return is program output."
        }
        ProgramFormat::Repl => "Only values emitted as program output enter the conversation.",
    };
    format!(
        "## Writing code for run_code\n\n`run_code` takes two required arguments: `code`, {program}, and `description`, a short summary of what the program does. The declarations below are SDK bindings for this program. A declaration does not make its name a directly callable tool; only names supplied as separate tool schemas may be called directly.{}\n\nInside the program:\n\n- Call tools as `await tools.name(args)` — quoted access for exotic names: `tools[\"my-tool\"](args)`. Every call resolves to the tool's typed canonical JSON value. Tool arguments must be lossless JSON.\n- A FAILED tool call rejects with `ToolCallError`, whose `toolName` identifies the failed tool and whose `message` is human-readable — `try/catch` it to handle and continue.\n- Independent read-only calls MAY overlap under `Promise.all` (safe calls run concurrently; mutating calls run alone, in submission order). Sequence dependent work with `await`.\n- {output} A successful tool result containing an image is attached after the run so you can inspect it on the next step; every other intermediate result stays out of the conversation, so extract just what you need.\n\nProgram-only SDK bindings:\n\n```ts\ntype JsonValue = null | boolean | number | string | JsonValue[] | {{ [key: string]: JsonValue }}\n\n{}\n\n{}\n\ntype ToolName = keyof ToolOutputMap\n\ndeclare class ToolCallError extends Error {{\n  readonly name: \"ToolCallError\";\n  readonly toolName: ToolName;\n}}\n\ndeclare const tools: {{\n  [K in ToolName]: (args: ToolArgsMap[K]) => Promise<ToolOutputMap[K]>;\n}}\n```",
        bash_example(tools, format),
        map("ToolArgsMap", args),
        map("ToolOutputMap", outputs)
    )
}
