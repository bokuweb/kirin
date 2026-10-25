use crate::typescript::{entries, supported, whitespace};
use kirin_core::ToolSpec;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use unicode_normalization::UnicodeNormalization;

const RESERVED: &[&str] = &[
    "False",
    "None",
    "True",
    "and",
    "as",
    "assert",
    "async",
    "await",
    "break",
    "class",
    "continue",
    "def",
    "del",
    "elif",
    "else",
    "except",
    "finally",
    "for",
    "from",
    "global",
    "if",
    "import",
    "in",
    "is",
    "lambda",
    "nonlocal",
    "not",
    "or",
    "pass",
    "raise",
    "return",
    "try",
    "while",
    "with",
    "yield",
    "__debug__",
];
const MAX_LIST_NESTING: usize = 180;
const MAX_CLASS_NAME_BASE: usize = 120;
const TYPING_ORDER: &[&str] = &["Any", "Literal", "NotRequired", "Protocol", "TypedDict"];

fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || unicode_ident::is_xid_start(c))
        && chars.all(unicode_ident::is_xid_continue)
        && name.chars().nfkc().eq(name.chars())
}
fn camel_case(raw: &str) -> String {
    let mut joined = String::new();
    for part in raw
        .split(|c| c == '_' || !unicode_ident::is_xid_continue(c))
        .filter(|p| !p.is_empty())
    {
        let mut chars = part.chars();
        let first = chars.next().expect("nonempty segment");
        // The reference uppercases charAt(0), one UTF-16 code unit. An astral
        // head is left unchanged rather than uppercasing its full code point.
        if first.len_utf16() == 1 {
            joined.extend(first.to_uppercase());
        } else {
            joined.push(first);
        }
        joined.extend(chars);
    }
    let joined: String = joined.nfkc().collect();
    if joined
        .chars()
        .next()
        .is_some_and(unicode_ident::is_xid_start)
    {
        joined
    } else {
        format!("Tool{joined}").nfkc().collect()
    }
}
fn cap(base: &str) -> String {
    let mut units = 0;
    base.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= MAX_CLASS_NAME_BASE
        })
        .collect()
}
fn child_name(base: &str, segment: &str) -> String {
    cap(&format!("{base}{segment}").nfkc().collect::<String>())
}
fn describe(value: Option<&str>) -> Option<String> {
    let collapsed = value?
        .split(whitespace)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::new();
    for c in collapsed.chars() {
        if matches!(c, '\u{0}'..='\u{8}' | '\u{e}'..='\u{1f}' | '\u{7f}'..='\u{9f}') {
            use std::fmt::Write;
            write!(out, "\\x{:02x}", c as u32).expect("string write");
        } else {
            out.push(c);
        }
    }
    (!out.is_empty()).then_some(out)
}
fn scalar(value: &Value) -> String {
    match value {
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => {
            let n = n.as_f64().expect("validated scalar");
            // Python literal integers are exact. JS's shortest decimal spelling
            // may denote a different integer than the actual integral f64.
            if n.fract() == 0.0 {
                format!("{n:.0}")
            } else {
                ryu_js::Buffer::new().format_finite(n).into()
            }
        }
        _ => value.to_string(),
    }
}
#[derive(Default)]
struct State {
    classes: Vec<String>,
    used: BTreeSet<String>,
    counters: BTreeMap<String, usize>,
    typing: BTreeSet<&'static str>,
}
impl State {
    fn allocate(&mut self, base: &str) -> String {
        let base = cap(base);
        if self.used.insert(base.clone()) {
            return base;
        }
        let counter = self.counters.entry(base.clone()).or_insert(2);
        loop {
            let name = format!("{base}{counter}");
            *counter += 1;
            if self.used.insert(name.clone()) {
                return name;
            }
        }
    }
    fn any(&mut self) -> &'static str {
        self.typing.insert("Any");
        "Any"
    }
}
// A document arena keeps deep unions linear rather than repeatedly copying
// every child's accumulated text. Object field lines flatten at their own site.
enum Part {
    Text(String),
    Child(usize),
}
#[derive(Default)]
struct Documents(Vec<Vec<Part>>);
impl Documents {
    fn add(&mut self, parts: Vec<Part>) -> usize {
        let id = self.0.len();
        self.0.push(parts);
        id
    }
    fn text(&mut self, text: impl Into<String>) -> usize {
        self.add(vec![Part::Text(text.into())])
    }
    fn flatten(&self, id: usize) -> String {
        let mut pending: Vec<_> = self.0[id].iter().rev().collect();
        let mut out = String::new();
        while let Some(part) = pending.pop() {
            match part {
                Part::Text(s) => out.push_str(s),
                Part::Child(id) => pending.extend(self.0[*id].iter().rev()),
            }
        }
        out
    }
}
enum Task<'a> {
    Visit {
        node: &'a Value,
        name: String,
        depth: usize,
    },
    Union(usize),
    Array,
    Object {
        node: &'a Value,
        name: String,
        count: usize,
    },
}
fn render_type(schema: &Value, root_name: &str, state: &mut State) -> String {
    // Validate the whole tree before allocating any class or import symbols.
    if !supported(schema) {
        return state.any().into();
    }
    let mut tasks = vec![Task::Visit {
        node: schema,
        name: root_name.into(),
        depth: 0,
    }];
    let mut docs = Documents::default();
    let mut results = Vec::new();
    while let Some(task) = tasks.pop() {
        match task {
            Task::Visit { node, name, depth } => {
                if let Some(branches) = node["oneOf"].as_array() {
                    tasks.push(Task::Union(branches.len()));
                    tasks.extend(
                        branches
                            .iter()
                            .enumerate()
                            .rev()
                            .map(|(i, node)| Task::Visit {
                                node,
                                name: child_name(&name, &(i + 1).to_string()),
                                depth,
                            }),
                    );
                    continue;
                }
                let text = match node["type"].as_str() {
                    None => state.any().into(),
                    Some("array") => {
                        if node.get("items").is_none() {
                            format!("list[{}]", state.any())
                        } else if depth >= MAX_LIST_NESTING {
                            state.any().into()
                        } else {
                            tasks.push(Task::Array);
                            tasks.push(Task::Visit {
                                node: &node["items"],
                                name,
                                depth: depth + 1,
                            });
                            continue;
                        }
                    }
                    Some("object") => {
                        let fields = entries(node["properties"].as_object());
                        if root_name.is_empty()
                            || fields.iter().any(|(name, _)| {
                                !identifier(name)
                                    || RESERVED.contains(name)
                                    || (name.starts_with("__") && !name.ends_with("__"))
                            })
                            || (fields.is_empty() && node["additionalProperties"] != false)
                        {
                            format!("dict[str, {}]", state.any())
                        } else {
                            let allocated = state.allocate(&name);
                            state.typing.insert("TypedDict");
                            tasks.push(Task::Object {
                                node,
                                name: allocated.clone(),
                                count: fields.len(),
                            });
                            tasks.extend(fields.into_iter().rev().map(|(field, node)| {
                                Task::Visit {
                                    node,
                                    name: child_name(&allocated, &camel_case(field)),
                                    depth: 1,
                                }
                            }));
                            continue;
                        }
                    }
                    Some("null") => "None".into(),
                    Some(ty) => {
                        if let Some(value) = node.get("const") {
                            state.typing.insert("Literal");
                            format!("Literal[{}]", scalar(value))
                        } else if let Some(values) = node["enum"].as_array() {
                            state.typing.insert("Literal");
                            format!(
                                "Literal[{}]",
                                values.iter().map(scalar).collect::<Vec<_>>().join(", ")
                            )
                        } else {
                            match ty {
                                "string" => "str",
                                "number" => "float",
                                "integer" => "int",
                                "boolean" => "bool",
                                _ => unreachable!("supported schema"),
                            }
                            .into()
                        }
                    }
                };
                results.push(docs.text(text));
            }
            Task::Union(count) => {
                let children = results.split_off(results.len() - count);
                let mut parts = Vec::new();
                for (i, child) in children.into_iter().enumerate() {
                    if i > 0 {
                        parts.push(Part::Text(" | ".into()));
                    }
                    parts.push(Part::Child(child));
                }
                results.push(docs.add(parts));
            }
            Task::Array => {
                let child = results.pop().expect("array child");
                results.push(docs.add(vec![
                    Part::Text("list[".into()),
                    Part::Child(child),
                    Part::Text("]".into()),
                ]));
            }
            Task::Object { node, name, count } => {
                let children = results.split_off(results.len() - count);
                let mut lines = vec![format!("class {name}(TypedDict):")];
                for ((field, schema), child) in entries(node["properties"].as_object())
                    .into_iter()
                    .zip(children)
                {
                    if let Some(description) = describe(schema["description"].as_str()) {
                        lines.push(format!("    # {description}"));
                    }
                    let required = node["required"]
                        .as_array()
                        .is_some_and(|names| names.iter().any(|n| n == field));
                    let text = docs.flatten(child);
                    if required {
                        lines.push(format!("    {field}: {text}"));
                    } else {
                        state.typing.insert("NotRequired");
                        lines.push(format!("    {field}: NotRequired[{text}]"));
                    }
                }
                if node["additionalProperties"] != false {
                    lines.push("    # Additional keys beyond those declared are allowed.".into());
                }
                if lines.len() == 1 {
                    lines.push("    pass".into());
                }
                state.classes.push(lines.join("\n"));
                results.push(docs.text(name));
            }
        }
    }
    docs.flatten(results.pop().expect("root type"))
}
/// Context-free projection. Objects have no declaration context and render as
/// `dict[str, Any]`; malformed or wider schemas degrade to `Any` whole.
pub fn schema_to_python(schema: &Value) -> String {
    render_type(schema, "", &mut State::default())
}

pub(crate) fn render(tools: &[ToolSpec]) -> String {
    let mut state = State::default();
    state.typing.insert("Protocol");
    let mut members = Vec::new();
    let mut statements = 0;
    for tool in tools {
        let name = camel_case(&tool.name);
        let args = render_type(&tool.input_schema, &format!("{name}Args"), &mut state);
        let output = tool.output_schema.as_ref().map_or_else(
            || "Any".into(),
            |s| render_type(s, &format!("{name}Output"), &mut state),
        );
        if tool.output_schema.is_none() {
            state.typing.insert("Any");
        }
        if identifier(&tool.name)
            && !RESERVED.contains(&tool.name.as_str())
            && !tool.name.starts_with('_')
        {
            let description = describe(Some(&tool.description));
            members.push(format!(
                "    async def {}(self, args: {args}) -> {output}:{}",
                tool.name,
                if description.is_some() { "" } else { " ..." }
            ));
            if let Some(description) = description {
                members.push(format!(
                    "        \"\"\"{}\"\"\"",
                    description.replace('\\', "\\\\").replace('"', "\\\"")
                ));
            }
            statements += 1;
        } else {
            members.push(format!(
                "    # tools[{}](args: {args}) -> {output}",
                serde_json::to_string(&tool.name).expect("string serialization")
            ));
            if let Some(description) = describe(Some(&tool.description)) {
                members.push(format!("    #   {description}"));
            }
        }
    }
    if statements == 0 {
        members.insert(0, "    pass".into());
    }
    let imports = TYPING_ORDER
        .iter()
        .filter(|s| state.typing.contains(**s))
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    let classes = if state.classes.is_empty() {
        String::new()
    } else {
        format!("{}\n\n", state.classes.join("\n\n"))
    };
    format!(
        "{}\n\n```python\nfrom typing import {imports}\n\nclass ToolCallError(Exception):\n    toolName: str\n\n{classes}class Tools(Protocol):\n{}\n\ntools: Tools\n```",
        include_str!("python_instructions.txt"),
        members.join("\n")
    )
}
