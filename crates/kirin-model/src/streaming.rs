//! Bounded SSE framing and Chat Completions assembly. No executable calls escape
//! until both a successful finish reason and the terminal data marker arrive.
//! Output limits settle safe text/reasoning only, after the same terminal marker.
use kirin_core::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn malformed() -> Error {
    Error::Adapter("invalid model stream".into())
}

#[derive(Default)]
struct CallFragments {
    id: Option<String>,
    name: String,
    arguments: String,
}

pub(crate) struct ChatStream {
    line: Vec<u8>,
    data: String,
    skip_lf: bool,
    first_line: bool,
    bytes: usize,
    done: bool,
    text: String,
    reasoning: String,
    calls: BTreeMap<u32, CallFragments>,
    reason: Option<String>,
    usage: Option<ModelUsage>,
    response: Option<ModelResponse>,
}

impl ChatStream {
    pub(crate) fn try_new() -> Result<Self> {
        Ok(Self {
            line: vec![],
            data: String::new(),
            skip_lf: false,
            first_line: true,
            bytes: 0,
            done: false,
            text: String::new(),
            reasoning: String::new(),
            calls: BTreeMap::new(),
            reason: None,
            usage: None,
            response: None,
        })
    }
    pub(crate) fn is_done(&self) -> bool {
        self.done
    }
    pub(crate) fn finish(self) -> Result<ModelResponse> {
        self.response.ok_or_else(malformed)
    }
    pub(crate) fn feed(&mut self, bytes: &[u8], observer: &dyn ModelObserver) -> Result<()> {
        self.bytes = self.bytes.checked_add(bytes.len()).ok_or_else(malformed)?;
        if self.bytes > 4_000_000 {
            return Err(Error::Adapter("model response too large".into()));
        }
        for &byte in bytes {
            if self.skip_lf {
                self.skip_lf = false;
                if byte == b'\n' {
                    continue;
                }
            }
            if byte == b'\r' || byte == b'\n' {
                let line = std::mem::take(&mut self.line);
                self.accept_line(&line, observer)?;
                if self.done {
                    return Ok(());
                }
                self.skip_lf = byte == b'\r';
            } else {
                self.line.push(byte);
            }
        }
        Ok(())
    }
    fn accept_line(&mut self, line: &[u8], observer: &dyn ModelObserver) -> Result<()> {
        let mut line = std::str::from_utf8(line).map_err(|_| malformed())?;
        if self.first_line {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
            self.first_line = false;
        }
        if line.is_empty() {
            if !self.data.is_empty() {
                let mut data = std::mem::take(&mut self.data);
                data.pop(); // Each data line contributes exactly one separator LF.
                if self.done {
                    return Err(malformed());
                }
                if data == "[DONE]" {
                    let response = self.assemble()?;
                    self.response = Some(response);
                    self.done = true;
                } else {
                    self.accept_json(
                        crate::json::from_str(&data).map_err(|_| malformed())?,
                        observer,
                    )?;
                }
            }
        } else if !line.starts_with(':') {
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            if field == "data" {
                self.data.push_str(value.strip_prefix(' ').unwrap_or(value));
                self.data.push('\n');
            }
        }
        Ok(())
    }
    fn accept_json(&mut self, value: Value, observer: &dyn ModelObserver) -> Result<()> {
        if value.get("error").is_some() {
            if crate::http_error::is_context_overflow(&value, crate::http_error::Protocol::Chat) {
                return Err(Error::ContextLengthExceeded);
            }
            return Err(malformed());
        }
        let choices = value
            .get("choices")
            .and_then(Value::as_array)
            .filter(|a| a.len() <= 1)
            .ok_or_else(malformed)?;
        let has_usage = value.get("usage").is_some_and(|v| !v.is_null());
        if has_usage {
            let usage = super::decode_usage(&value)?.ok_or_else(malformed)?;
            if self.usage.as_ref().is_some_and(|prior| {
                serde_json::to_value(prior).ok() != serde_json::to_value(&usage).ok()
            }) {
                return Err(malformed());
            }
            observer.emit(ModelDelta::try_usage(usage.clone())?);
            self.usage = Some(usage);
        }
        let Some(choice) = choices.first() else {
            return if has_usage { Ok(()) } else { Err(malformed()) };
        };
        if self.reason.is_some() || choice["index"].as_u64() != Some(0) {
            return Err(malformed());
        }
        let delta = choice
            .get("delta")
            .and_then(Value::as_object)
            .ok_or_else(malformed)?;
        if delta
            .get("role")
            .is_some_and(|v| !v.is_null() && v != "assistant")
            || delta.get("function_call").is_some_and(|v| !v.is_null())
        {
            return Err(malformed());
        }
        // Unsupported rich/replay formats cannot be silently dropped.
        for field in ["refusal", "reasoning", "audio"] {
            if delta.get(field).is_some_and(|v| !v.is_null() && v != "") {
                return Err(Error::Adapter("unsupported model stream content".into()));
            }
        }
        match delta.get("reasoning_content") {
            None | Some(Value::Null) => {}
            Some(Value::String(text)) => {
                if !text.is_empty() {
                    self.reasoning.push_str(text);
                    observer.emit(ModelDelta::try_new(ModelDeltaData::Reasoning {
                        text: text.clone(),
                    })?);
                }
            }
            _ => return Err(malformed()),
        }
        match delta.get("content") {
            None | Some(Value::Null) => {}
            Some(Value::String(text)) => {
                if !text.is_empty() {
                    self.text.push_str(text);
                    observer.emit(ModelDelta::try_new(ModelDeltaData::Text {
                        text: text.clone(),
                    })?);
                }
            }
            _ => return Err(malformed()),
        }
        if let Some(raw) = delta.get("tool_calls").filter(|raw| !raw.is_null()) {
            for part in raw
                .as_array()
                .filter(|a| a.len() <= 128)
                .ok_or_else(malformed)?
            {
                let index = part["index"]
                    .as_u64()
                    .filter(|n| *n < 128)
                    .ok_or_else(malformed)? as u32;
                if part
                    .get("type")
                    .is_some_and(|v| !v.is_null() && v != "function")
                {
                    return Err(malformed());
                }
                let id = match part.get("id") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    _ => return Err(malformed()),
                };
                let function = match part.get("function") {
                    None | Some(Value::Null) => None,
                    Some(Value::Object(function)) => Some(function),
                    _ => return Err(malformed()),
                };
                let name = match function.and_then(|function| function.get("name")) {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if s.is_empty() => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    _ => return Err(malformed()),
                };
                let arguments = match function.and_then(|function| function.get("arguments")) {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(s)) => s.clone(),
                    _ => return Err(malformed()),
                };
                let event = if id.is_none() && name.is_none() && arguments.is_empty() {
                    // Empty provider fragments still establish the wire slot,
                    // but there is no validated presentation delta to emit.
                    None
                } else {
                    Some(ModelDelta::try_new(ModelDeltaData::ToolCall {
                        index,
                        id: id.clone(),
                        name: name.clone(),
                        arguments: arguments.clone(),
                    })?)
                };
                let call = self.calls.entry(index).or_default();
                if let Some(id) = id {
                    if call.id.as_ref().is_some_and(|prior| prior != &id) {
                        return Err(malformed());
                    }
                    call.id = Some(id);
                }
                if let Some(name) = name {
                    call.name.push_str(&name);
                }
                call.arguments.push_str(&arguments);
                if call.name.len() > 128 || call.arguments.len() > 1_000_000 {
                    return Err(malformed());
                }
                if let Some(event) = event {
                    observer.emit(event);
                }
            }
        }
        if let Some(reason) = choice.get("finish_reason").filter(|v| !v.is_null()) {
            let reason = reason
                .as_str()
                .filter(|s| matches!(*s, "stop" | "tool_calls" | "length"))
                .ok_or_else(malformed)?;
            self.reason = Some(reason.into());
        }
        Ok(())
    }
    fn assemble(&self) -> Result<ModelResponse> {
        let reason = self.reason.as_deref().ok_or_else(malformed)?;
        let truncated = reason == "length";
        if !truncated && (reason == "tool_calls") != !self.calls.is_empty() {
            return Err(malformed());
        }
        if !truncated && self.text.is_empty() && self.reasoning.is_empty() && self.calls.is_empty()
        {
            return Err(Error::Transient);
        }
        let mut calls = Vec::new();
        if !truncated {
            for (expected, (&index, call)) in self.calls.iter().enumerate() {
                if index as usize != expected {
                    return Err(malformed());
                }
                calls.push(json!({"id":call.id.as_deref().ok_or_else(malformed)?, "type":"function", "function":{"name":call.name,"arguments":call.arguments}}));
            }
        }
        let mut response=super::decode_response(
            json!({"choices":[{"finish_reason":reason,"message":{"content":self.text,"reasoning_content":self.reasoning,"tool_calls":calls}}]}),
        )?.into_data();
        response.input_tokens = self.usage.as_ref().map_or(0, |u| u.input_tokens);
        response.output_tokens = self.usage.as_ref().map_or(0, |u| u.output_tokens);
        response.usage = self.usage.clone();
        ModelResponse::try_new(response)
    }
}

#[cfg(test)]
mod nullable_tests;

#[cfg(test)]
mod tests {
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
    fn event(delta: Value, finish: Value) -> String {
        // SSE multiline data, lone CR, CRLF and LF separators are all legal.
        let json = serde_json::to_string_pretty(
            &json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]}),
        )
        .unwrap();
        let data = json
            .lines()
            .map(|line| format!("data: {line}\r\n"))
            .collect::<String>();
        format!(": heartbeat\r{data}\n")
    }
    #[derive(Debug, Clone)]
    enum LimitCommand {
        Text(String),
        Reasoning(String),
        Arguments(u32, String),
        Notice,
    }
    fn limit_command() -> impl Strategy<Value = LimitCommand> {
        let text = prop::collection::vec(any::<char>(), 0..16)
            .prop_map(|chars| chars.into_iter().collect::<String>());
        prop_oneof![
            3 => text.clone().prop_map(LimitCommand::Text),
            3 => text.clone().prop_map(LimitCommand::Reasoning),
            3 => (prop_oneof![Just(0), Just(127)], prop_oneof![Just("{}".into()), Just("{".into()), Just(String::new()), text])
                .prop_map(|(index, text)| LimitCommand::Arguments(index, text)),
            1 => Just(LimitCommand::Notice),
        ]
    }
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]
        #[test]
        fn output_limit_histories_preserve_only_safe_content(
            commands in prop::collection::vec(limit_command(), 0..=32),
            width in 1usize..24,
        ) {
            let mut parser = ChatStream::try_new().unwrap();
            let observer = Observer::default();
            // Independent model of observer output, not parser internals.
            let mut text = String::new();
            let mut reasoning = String::new();
            let mut arguments = Vec::new();
            for (step, command) in commands.iter().enumerate() {
                let wire = match command {
                    LimitCommand::Text(s) => {
                        text.push_str(s);
                        event(json!({"content":s}), Value::Null)
                    }
                    LimitCommand::Reasoning(s) => {
                        reasoning.push_str(s);
                        event(json!({"reasoning_content":s}), Value::Null)
                    }
                    LimitCommand::Arguments(index, s) => {
                        if !s.is_empty() {
                            arguments.push((*index, s.clone()));
                        }
                        event(json!({"tool_calls":[{"index":index,"function":{"arguments":s}}]}), Value::Null)
                    }
                    LimitCommand::Notice => ": ping\n\n".into(),
                };
                for bytes in wire.as_bytes().chunks(width) {
                    prop_assert!(parser.feed(bytes, &observer).is_ok(), "step {step}: {command:?}");
                    prop_assert!(!parser.is_done() && parser.response.is_none());
                }
                let deltas = observer.0.lock().unwrap();
                let seen_text: String = deltas.iter().filter_map(|d| match d.to_data() {
                    ModelDeltaData::Text { text } => Some(text), _ => None,
                }).collect();
                let seen_reasoning: String = deltas.iter().filter_map(|d| match d.to_data() {
                    ModelDeltaData::Reasoning { text } => Some(text), _ => None,
                }).collect();
                let seen_arguments: Vec<_> = deltas.iter().filter_map(|d| match d.to_data() {
                    ModelDeltaData::ToolCall { index, arguments, .. } => Some((index, arguments)), _ => None,
                }).collect();
                prop_assert_eq!(&seen_text, &text, "step {}: {:?}", step, command);
                prop_assert_eq!(&seen_reasoning, &reasoning, "step {}: {:?}", step, command);
                prop_assert_eq!(&seen_arguments, &arguments, "step {}: {:?}", step, command);
            }
            parser.feed(event(json!({}), json!("length")).as_bytes(), &observer).unwrap();
            prop_assert!(!parser.is_done() && parser.response.is_none());
            parser.feed(b"data: [DONE]\n\n", &observer).unwrap();
            prop_assert!(parser.is_done());
            let result = parser.finish().unwrap();
            prop_assert_eq!(result.finish, ModelFinish::MaxTokens);
            prop_assert_eq!(&result.text, &text);
            prop_assert_eq!(result.reasoning.as_ref().map(|r|r.text.as_str()), if reasoning.is_empty() {None} else {Some(reasoning.as_str())});
            prop_assert!(result.calls.is_empty() && result.replay.is_none());
            prop_assert!(result.usage.is_none());
        }

        #[test]
        fn arbitrary_utf8_transport_partitions_preserve_response(
            fragments in prop::collection::vec(prop::collection::vec(any::<char>(),0..16),1..8),
            sizes in prop::collection::vec(1usize..97,1..32),
            thoughts in prop::collection::vec(prop::collection::vec(any::<char>(),0..16),1..8),
            argument in prop::collection::vec(any::<char>(),0..24),
        ) {
            let mut wire = "\u{feff}: initial\n\n".to_string();
            let mut expected = "本文".to_string();
            let mut expected_reasoning = "計画".to_string();
            wire.push_str(&event(json!({"reasoning_content":"計画"}),Value::Null));
            for fragment in thoughts {
                let text:String=fragment.into_iter().collect();
                expected_reasoning.push_str(&text);
                wire.push_str(&event(json!({"reasoning_content":text}),Value::Null));
            }
            wire.push_str(&event(json!({"content":"本文"}),Value::Null));
            for fragment in fragments {
                let text:String=fragment.into_iter().collect();
                expected.push_str(&text);
                wire.push_str(&event(json!({"content":text}),Value::Null));
            }
            let argument:String=argument.into_iter().collect();
            let args=serde_json::to_string(&json!({"value":argument})).unwrap();
            // Function names and JSON arguments both span provider events.
            wire.push_str(&event(json!({"tool_calls":[{"index":1,"id":"b","function":{"name":"other","arguments":"{}"}},{"index":0,"id":"a","function":{"name":"re","arguments":""}}]}),Value::Null));
            for (i,ch) in args.chars().enumerate() {
                let mut function=json!({"arguments":ch.to_string()});
                if i==0 { function["name"]=json!("ad"); }
                wire.push_str(&event(json!({"tool_calls":[{"index":0,"function":function}]}),Value::Null));
            }
            wire.push_str(&event(json!({}),json!("tool_calls")));
            wire.push_str("data: {\"choices\":[],\"usage\":{\"prompt_tokens\":31,\"completion_tokens\":7}}\n\n");
            let observer=Observer::default();
            let mut parser=ChatStream::try_new().unwrap();
            let bytes=wire.as_bytes();
            let mut offset=0;
            for size in sizes.iter().cycle() {
                if offset==bytes.len() { break; }
                let end=(offset+size).min(bytes.len());
                parser.feed(&bytes[offset..end],&observer).unwrap();
                prop_assert!(!parser.is_done());
                prop_assert!(parser.response.is_none());
                offset=end;
            }
            let premature_usage=observer.0.lock().unwrap().iter().any(|delta|matches!(delta.to_data(),ModelDeltaData::Usage {..}));
            prop_assert!(premature_usage);
            // The protocol marker terminates even if the TCP stream stays open.
            parser.feed(b"data: [DONE]\n\nignored bytes after terminal marker",&observer).unwrap();
            prop_assert!(parser.is_done());
            let result=parser.finish().unwrap();
            prop_assert_eq!(result.text.as_str(),expected.as_str());
            prop_assert_eq!(result.reasoning.as_ref().unwrap().text.as_str(),expected_reasoning.as_str());
            prop_assert_eq!(result.calls.len(),2);
            prop_assert_eq!(result.calls[0].id.as_str(),"a");
            prop_assert_eq!(result.calls[0].name.as_str(),"read");
            prop_assert_eq!(&result.calls[0].arguments,&json!({"value":argument}));
            prop_assert_eq!(result.calls[1].id.as_str(),"b");
            prop_assert_eq!((result.input_tokens,result.output_tokens),(31,7));
            let preview:String=observer.0.lock().unwrap().iter().filter_map(|d|match d.to_data() {ModelDeltaData::Text {text}=>Some(text),_=>None}).collect();
            prop_assert_eq!(preview,expected);
            let reasoning_preview:String=observer.0.lock().unwrap().iter().filter_map(|d|match d.to_data() {ModelDeltaData::Reasoning {text}=>Some(text),_=>None}).collect();
            prop_assert_eq!(reasoning_preview,expected_reasoning);
        }
    }
    #[test]
    fn empty_argument_fragments_preserve_calls_without_invalid_previews() {
        let observer = Observer::default();
        let mut parser = ChatStream::try_new().unwrap();
        for delta in [
            json!({"tool_calls":[{"index":0,"id":"a","function":{"name":"read","arguments":"{}"}}]}),
            json!({"tool_calls":[{"index":0,"function":{"arguments":""}}]}),
        ] {
            parser
                .feed(event(delta, Value::Null).as_bytes(), &observer)
                .unwrap();
        }
        parser
            .feed(event(json!({}), json!("tool_calls")).as_bytes(), &observer)
            .unwrap();
        parser.feed(b"data: [DONE]\n\n", &observer).unwrap();
        let result = parser.finish().unwrap();
        assert_eq!(result.finish, ModelFinish::Complete);
        assert_eq!(result.calls.len(), 1);
        assert_eq!(result.calls[0].arguments, json!({}));
        assert_eq!(observer.0.lock().unwrap().len(), 1);
    }
    #[test]
    fn exact_wire_bound_and_excess_are_distinct() {
        let response = format!(
            "{}data: [DONE]\n\n",
            event(json!({"content":"ok"}), json!("stop"))
        );
        for extra in [0, 1] {
            let wire = format!(
                ":{}\n\n{response}",
                "x".repeat(4_000_000 - response.len() - 3 + extra)
            );
            let mut parser = ChatStream::try_new().unwrap();
            let result = parser.feed(wire.as_bytes(), &NoModelObserver);
            assert_eq!(result.is_ok(), extra == 0);
            if extra == 0 {
                assert_eq!(parser.finish().unwrap().text, "ok");
            }
        }
    }
    #[test]
    fn unsupported_replay_and_ambiguous_calls_are_rejected() {
        let cases = [
            event(
                json!({"reasoning_content":{"private":"thinking"}}),
                Value::Null,
            ),
            event(json!({"content":[{"type":"image"}]}), Value::Null),
            format!(
                "{}{}",
                event(
                    json!({"tool_calls":[{"index":0,"id":"a","function":{"name":"read","arguments":"{"}}]}),
                    Value::Null
                ),
                event(
                    json!({"tool_calls":[{"index":0,"id":"b","function":{"arguments":"}"}}]}),
                    json!("tool_calls")
                )
            ),
            event(
                json!({"tool_calls":[{"index":0,"id":"a","function":{"name":"read","arguments":"{}"}},{"index":1,"id":"a","function":{"name":"read","arguments":"{}"}}]}),
                json!("tool_calls"),
            ),
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":-1,\"completion_tokens\":2}}\n\n"
                .into(),
        ];
        for wire in cases {
            let mut parser = ChatStream::try_new().unwrap();
            assert!(
                parser
                    .feed(
                        format!("{wire}data: [DONE]\n\n").as_bytes(),
                        &NoModelObserver
                    )
                    .is_err()
            );
        }
    }
}
