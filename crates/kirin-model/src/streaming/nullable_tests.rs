use super::*;
use proptest::prelude::*;
use std::sync::Mutex;

#[derive(Default)]
struct Observer(Mutex<Vec<ModelDelta>>);
impl ModelObserver for Observer {
    fn emit(&self, delta: ModelDelta) {
        self.0.lock().unwrap().push(delta);
    }
}

#[derive(Clone, Debug)]
enum Command {
    Text(String),
    Reasoning(String),
    Value(String),
    Nulls(u8),
    Slot(bool),
}

fn command() -> impl Strategy<Value = Command> {
    let text = prop::collection::vec(any::<char>(), 0..12)
        .prop_map(|chars| chars.into_iter().collect::<String>());
    prop_oneof![
        3 => text.clone().prop_map(Command::Text),
        3 => text.clone().prop_map(Command::Reasoning),
        3 => text.prop_map(Command::Value),
        2 => (0u8..32).prop_map(Command::Nulls),
        2 => any::<bool>().prop_map(Command::Slot),
    ]
}

fn event(delta: Value, finish: Value) -> String {
    format!(
        "data: {}\n\n",
        json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn nullable_histories_preserve_observations_and_validated_calls(
        commands in prop::collection::vec(command(), 0..=32),
        width in 1usize..33,
        rejection in 0u8..6,
    ) {
        let mut parser = ChatStream::try_new().unwrap();
        let observer = Observer::default();
        let prefix = "{\"value\":\"";
        parser.feed(event(json!({"tool_calls":[{"index":0,"id":"lookup-1","type":"function","function":{"name":"read","arguments":prefix}}]}), Value::Null).as_bytes(), &observer).unwrap();
        // The oracle accumulates logical output independently of wire parsing.
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut value = String::new();
        let mut expected_arguments = prefix.to_owned();
        for (step, command) in commands.iter().enumerate() {
            let delta = match command {
                Command::Text(s) => {
                    text.push_str(s);
                    json!({"content":s,"tool_calls":null})
                }
                Command::Reasoning(s) => {
                    reasoning.push_str(s);
                    json!({"reasoning_content":s,"tool_calls":null})
                }
                Command::Value(s) => {
                    value.push_str(s);
                    let encoded = serde_json::to_string(s).unwrap();
                    let fragment = &encoded[1..encoded.len()-1];
                    expected_arguments.push_str(fragment);
                    json!({"tool_calls":[{"index":0,"type":null,"function":{"name":null,"arguments":fragment}}]})
                }
                Command::Nulls(mask) => {
                    let mut delta = json!({});
                    for (bit, field) in ["role","content","reasoning_content","tool_calls","function_call"].iter().enumerate() {
                        if mask & (1 << bit) != 0 { delta[*field] = Value::Null; }
                    }
                    delta
                }
                Command::Slot(include_function) => {
                    let mut slot = json!({"index":0,"id":null,"type":null});
                    if *include_function { slot["function"] = Value::Null; }
                    json!({"tool_calls":[slot]})
                }
            };
            for bytes in event(delta, Value::Null).as_bytes().chunks(width) {
                parser.feed(bytes, &observer).unwrap();
            }
            prop_assert!(!parser.is_done() && parser.response.is_none(), "step {}: {:?}", step, command);
            let events = observer.0.lock().unwrap();
            let mut seen_text = String::new();
            let mut seen_reasoning = String::new();
            let mut seen_arguments = String::new();
            let mut seen_name = String::new();
            let mut identities = vec![];
            for item in events.iter() {
                match item.to_data() {
                    ModelDeltaData::Text { text } => seen_text.push_str(&text),
                    ModelDeltaData::Reasoning { text } => seen_reasoning.push_str(&text),
                    ModelDeltaData::ToolCall { index, id, name, arguments } => {
                        prop_assert_eq!(index, 0);
                        if let Some(id) = id { identities.push(id); }
                        if let Some(name) = name { seen_name.push_str(&name); }
                        seen_arguments.push_str(&arguments);
                    }
                    ModelDeltaData::Usage { .. } => prop_assert!(false, "unexpected usage event"),
                }
            }
            prop_assert_eq!(&seen_text, &text, "step {}: {:?}", step, command);
            prop_assert_eq!(&seen_reasoning, &reasoning, "step {}: {:?}", step, command);
            prop_assert_eq!(&seen_arguments, &expected_arguments, "step {}: {:?}", step, command);
            prop_assert_eq!(seen_name, "read");
            prop_assert_eq!(identities, vec!["lookup-1"]);
        }
        if rejection != 0 {
            let invalid = match rejection {
                1 => json!({"role":"user"}),
                2 => json!({"tool_calls":false}),
                3 => json!({"tool_calls":[{"index":0,"function":false}]}),
                4 => json!({"tool_calls":[{"index":0,"type":"custom"}]}),
                _ => json!({"function_call":{"name":"read","arguments":"{}"}}),
            };
            prop_assert!(parser.feed(event(invalid, Value::Null).as_bytes(), &observer).is_err());
            prop_assert!(!parser.is_done() && parser.response.is_none());
            prop_assert!(parser.finish().is_err());
        } else {
            parser.feed(event(json!({"tool_calls":[{"index":0,"function":{"arguments":"\"}"}}]}), Value::Null).as_bytes(), &observer).unwrap();
            parser.feed(event(json!({"role":null,"tool_calls":null}), json!("tool_calls")).as_bytes(), &observer).unwrap();
            prop_assert!(!parser.is_done() && parser.response.is_none());
            parser.feed(b"data: [DONE]\n\n", &observer).unwrap();
            let response = parser.finish().unwrap();
            prop_assert_eq!(response.finish, ModelFinish::Complete);
            prop_assert_eq!(&response.text, &text);
            prop_assert_eq!(response.reasoning.as_ref().map(|r| r.text.as_str()), if reasoning.is_empty() {None} else {Some(reasoning.as_str())});
            prop_assert_eq!(response.calls.len(), 1);
            prop_assert_eq!(&response.calls[0].id, "lookup-1");
            prop_assert_eq!(&response.calls[0].name, "read");
            prop_assert_eq!(&response.calls[0].arguments, &json!({"value":value}));
        }
    }
}
