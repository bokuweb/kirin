//! Bounded Messages SSE state machine. Only message_stop publishes a response.
use super::{decode_messages_response, invalid, string, usage};
use kirin_core::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

struct Block {
    value: Value,
    json: String,
    partial: bool,
    closed: bool,
    call_index: Option<u32>,
}
pub(super) struct MessagesStream {
    model: String,
    line: Vec<u8>,
    data: String,
    event: String,
    first_line: bool,
    skip_lf: bool,
    bytes: usize,
    message: Option<Value>,
    blocks: Vec<Block>,
    wire_indices: BTreeMap<u64, usize>,
    stopped: bool,
    response: Option<ModelResponse>,
}
impl MessagesStream {
    pub(super) fn try_new(model: String) -> Result<Self> {
        if model.trim().is_empty() || model.len() > 256 || model.chars().any(char::is_control) {
            return Err(Error::Invalid("stream model".into()));
        }
        Ok(Self {
            model,
            line: vec![],
            data: String::new(),
            event: String::new(),
            first_line: true,
            skip_lf: false,
            bytes: 0,
            message: None,
            blocks: vec![],
            wire_indices: BTreeMap::new(),
            stopped: false,
            response: None,
        })
    }
    pub(super) fn is_done(&self) -> bool {
        self.response.is_some()
    }
    pub(super) fn finish(self) -> Result<ModelResponse> {
        self.response.ok_or(Error::Transient)
    }
    pub(super) fn feed(&mut self, bytes: &[u8], observer: &dyn ModelObserver) -> Result<()> {
        self.bytes = self.bytes.checked_add(bytes.len()).ok_or_else(invalid)?;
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
                self.line(&line, observer)?;
                self.skip_lf = byte == b'\r';
                if self.is_done() {
                    return Ok(());
                }
            } else {
                self.line.push(byte);
            }
        }
        Ok(())
    }
    fn line(&mut self, raw: &[u8], observer: &dyn ModelObserver) -> Result<()> {
        let mut line = std::str::from_utf8(raw).map_err(|_| invalid())?;
        if self.first_line {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
            self.first_line = false;
        }
        if line.is_empty() {
            let event = std::mem::take(&mut self.event);
            let mut data = std::mem::take(&mut self.data);
            if data.is_empty() {
                return Ok(());
            }
            data.pop();
            let value = crate::json::from_str(&data).map_err(|_| invalid())?;
            if value["type"] != event {
                return Err(invalid());
            }
            return self.accept(&event, value, observer);
        }
        if line.starts_with(':') {
            return Ok(());
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event = value.into(),
            "data" => {
                self.data.push_str(value);
                self.data.push('\n');
            }
            _ => {}
        }
        Ok(())
    }
    fn accept(&mut self, event: &str, value: Value, observer: &dyn ModelObserver) -> Result<()> {
        match event {
            "ping" => return Ok(()),
            "error" => {
                if crate::http_error::is_context_overflow(
                    &value,
                    crate::http_error::Protocol::Messages,
                ) {
                    return Err(Error::ContextLengthExceeded);
                }
                return Err(match value["error"]["type"].as_str() {
                    Some("overloaded_error" | "rate_limit_error" | "api_error") => Error::Transient,
                    _ => Error::Adapter("Messages stream error".into()),
                });
            }
            "message_start" => {
                if self.message.is_some() {
                    return Err(invalid());
                }
                let message = &value["message"];
                if message["type"] != "message"
                    || message["role"] != "assistant"
                    || message["content"].as_array().is_none_or(|v| !v.is_empty())
                    || !message["stop_reason"].is_null()
                {
                    return Err(invalid());
                }
                let report = usage(&message["usage"])?;
                observer.emit(ModelDelta::try_usage(report)?);
                self.message = Some(message.clone());
                return Ok(());
            }
            "content_block_start"
            | "content_block_delta"
            | "content_block_stop"
            | "message_delta"
            | "message_stop" => {}
            _ => return Ok(()),
        }
        if self.message.is_none() {
            return Err(invalid());
        }
        if event == "message_stop" {
            if !self.stopped || self.blocks.iter().any(|b| !b.closed) {
                return Err(invalid());
            }
            let mut message = self.message.take().ok_or_else(invalid)?;
            // The terminal reason determines whether tentative tool JSON can be used.
            if message["stop_reason"] != "max_tokens" {
                for block in &mut self.blocks {
                    if block.partial {
                        block.value["input"] =
                            crate::json::from_str(&block.json).map_err(|_| invalid())?;
                        if !block.value["input"].is_object() {
                            return Err(invalid());
                        }
                    }
                }
            }
            message["content"] = json!(self.blocks.iter().map(|b| &b.value).collect::<Vec<_>>());
            self.response = Some(decode_messages_response(&self.model, message)?);
            return Ok(());
        }
        if event == "message_delta" {
            let delta = value["delta"].as_object().ok_or_else(invalid)?;
            let reason = delta
                .get("stop_reason")
                .filter(|v| !v.is_null())
                .map(|v| v.as_str().ok_or_else(invalid))
                .transpose()?;
            if let Some(reason) = reason
                && !matches!(
                    reason,
                    "end_turn" | "stop_sequence" | "tool_use" | "max_tokens"
                )
            {
                return Err(Error::Adapter("Messages response did not complete".into()));
            }
            let message = self.message.as_mut().ok_or_else(invalid)?;
            // A later reason must not turn truncated output into executable calls,
            // or hide a completed tool turn. Usage-only deltas remain cumulative.
            if let Some(reason) = reason
                && self.stopped
                && message["stop_reason"] != reason
            {
                return Err(invalid());
            }
            if let Some(raw) = value.get("usage") {
                let incoming = raw.as_object().ok_or_else(invalid)?;
                for name in [
                    "input_tokens",
                    "output_tokens",
                    "cache_read_input_tokens",
                    "cache_creation_input_tokens",
                ] {
                    if let Some(value) = incoming.get(name) {
                        let count = value
                            .as_u64()
                            .filter(|n| *n <= 9_007_199_254_740_991)
                            .ok_or_else(invalid)?;
                        message["usage"][name] = json!(count);
                    }
                }
                observer.emit(ModelDelta::try_usage(usage(&message["usage"])?)?);
            }
            if let Some(reason) = reason {
                message["stop_reason"] = json!(reason);
                self.stopped = true;
            }
            return Ok(());
        }
        // Wire indices identify blocks; arrival order determines replay/tool ordinals.
        let wire_index = value["index"]
            .as_u64()
            .filter(|n| *n <= 9_007_199_254_740_991)
            .ok_or_else(invalid)?;
        if event == "content_block_start" {
            if self.stopped
                || self.blocks.len() >= 1024
                || self.wire_indices.contains_key(&wire_index)
            {
                return Err(invalid());
            }
            let block = value["content_block"].clone();
            let call_index = match block["type"].as_str() {
                Some("text") => {
                    emit_text(observer, false, string(&block, "text")?)?;
                    None
                }
                Some("thinking") => {
                    emit_text(observer, true, string(&block, "thinking")?)?;
                    if block.get("signature").is_some_and(|v| !v.is_string()) {
                        return Err(invalid());
                    }
                    None
                }
                Some("redacted_thinking") => {
                    string(&block, "data")?;
                    None
                }
                Some("tool_use") => {
                    let call = ToolCall::try_call(
                        &string(&block, "id")?,
                        &string(&block, "name")?,
                        block["input"].clone(),
                    )
                    .map_err(|_| invalid())?;
                    let ordinal = self
                        .blocks
                        .iter()
                        .filter(|b| b.call_index.is_some())
                        .count() as u32;
                    observer.emit(ModelDelta::try_new(ModelDeltaData::ToolCall {
                        index: ordinal,
                        id: Some(call.id.clone()),
                        name: Some(call.name.clone()),
                        // Initial input is tentative: nonempty JSON deltas replace it.
                        arguments: String::new(),
                    })?);
                    Some(ordinal)
                }
                _ => return Err(invalid()),
            };
            self.wire_indices.insert(wire_index, self.blocks.len());
            self.blocks.push(Block {
                value: block,
                json: String::new(),
                partial: false,
                closed: false,
                call_index,
            });
            return Ok(());
        }
        let index = *self.wire_indices.get(&wire_index).ok_or_else(invalid)?;
        let block = self
            .blocks
            .get_mut(index)
            .filter(|b| !b.closed)
            .ok_or_else(invalid)?;
        if event == "content_block_stop" {
            if let Some(ordinal) = block.call_index
                && !block.partial
            {
                observer.emit(ModelDelta::try_new(ModelDeltaData::ToolCall {
                    index: ordinal,
                    id: None,
                    name: None,
                    arguments: block.value["input"].to_string(),
                })?);
            }
            block.closed = true;
            return Ok(());
        }
        if event != "content_block_delta" {
            return Err(invalid());
        }
        let delta = &value["delta"];
        let (field, fragment) = match (block.value["type"].as_str(), delta["type"].as_str()) {
            (Some("text"), Some("text_delta")) => {
                let part = string(delta, "text")?;
                emit_text(observer, false, part.clone())?;
                ("text", part)
            }
            (Some("thinking"), Some("thinking_delta")) => {
                let part = string(delta, "thinking")?;
                emit_text(observer, true, part.clone())?;
                ("thinking", part)
            }
            (Some("thinking"), Some("signature_delta")) => {
                ("signature", string(delta, "signature")?)
            }
            (Some("tool_use"), Some("input_json_delta")) => {
                let fragment = string(delta, "partial_json")?;
                if fragment.is_empty() {
                    return Ok(());
                }
                block.json.push_str(&fragment);
                block.partial = true;
                observer.emit(ModelDelta::try_new(ModelDeltaData::ToolCall {
                    index: block.call_index.ok_or_else(invalid)?,
                    id: None,
                    name: None,
                    arguments: fragment,
                })?);
                return Ok(());
            }
            _ => return Err(invalid()),
        };
        // Preserve the allocation across fragments, including opaque signatures.
        let Value::String(text) = block
            .value
            .as_object_mut()
            .ok_or_else(invalid)?
            .entry(field)
            .or_insert_with(|| Value::String(String::new()))
        else {
            return Err(invalid());
        };
        text.push_str(&fragment);
        Ok(())
    }
}
fn emit_text(observer: &dyn ModelObserver, reasoning: bool, text: String) -> Result<()> {
    if !text.is_empty() {
        observer.emit(ModelDelta::try_new(if reasoning {
            ModelDeltaData::Reasoning { text }
        } else {
            ModelDeltaData::Text { text }
        })?);
    }
    Ok(())
}

#[cfg(test)]
mod string_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    fn event(value: Value) -> String {
        format!(
            "event: {}\r\ndata: {}\r\n\r\n",
            value["type"].as_str().unwrap(),
            value
        )
    }
    fn events() -> Vec<Value> {
        vec![
            json!({"type":"message_start","message":{"type":"message","role":"assistant","content":[],"stop_reason":null,"usage":{"input_tokens":5,"output_tokens":0,"cache_read_input_tokens":2}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"考える🌸"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"opaque"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"c1","name":"read","input":{}}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"a\"}"}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":9}}),
            json!({"type":"message_stop"}),
        ]
    }
    #[derive(Default)]
    struct Capture(std::sync::Mutex<std::collections::BTreeMap<u32, String>>);
    impl ModelObserver for Capture {
        fn emit(&self, delta: ModelDelta) {
            if let ModelDeltaData::ToolCall {
                index, arguments, ..
            } = &*delta
            {
                self.0
                    .lock()
                    .unwrap()
                    .entry(*index)
                    .or_default()
                    .push_str(arguments);
            }
        }
    }
    #[test]
    fn shared_reference_streams_preserve_settled_content_and_errors() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../tests/fixtures/messages_stream.json"))
                .unwrap();
        for case in cases {
            let wire = case["events"]
                .as_array()
                .unwrap()
                .iter()
                .cloned()
                .map(event)
                .collect::<String>();
            for width in [1, 7, 64] {
                let mut stream = MessagesStream::try_new("test".into()).unwrap();
                let capture = Capture::default();
                let result = wire
                    .as_bytes()
                    .chunks(width)
                    .try_for_each(|chunk| stream.feed(chunk, &capture))
                    .and_then(|()| stream.finish());
                let label = format!("{} / {width}", case["name"]);
                if let Some(code) = case["error"].as_str() {
                    assert!(
                        matches!(
                            (&result, code),
                            (Err(Error::Transient), "EMPTY_RESPONSE" | "STREAM_CLOSED")
                                | (Err(Error::Adapter(_)), "MALFORMED_RESPONSE")
                        ),
                        "{label}: {result:?}"
                    );
                    continue;
                }
                let response = result.unwrap_or_else(|error| panic!("{label}: {error}"));
                assert_eq!(
                    response.finish == ModelFinish::MaxTokens,
                    case["finish"] == "max_tokens",
                    "{label}"
                );
                assert_eq!(
                    serde_json::to_value(response.replay.as_ref().map_or(&[][..], |r| &r.blocks))
                        .unwrap(),
                    case["expected"]["blocks"],
                    "{label}"
                );
                let usage = response.usage.as_ref().unwrap();
                assert_eq!(
                    json!({"input_tokens":usage.input_tokens,"output_tokens":usage.output_tokens,
                    "cache_read_tokens":usage.cache_read_tokens,"cache_write_tokens":usage.cache_write_tokens}),
                    case["expected"]["usage"],
                    "{label}"
                );
                let arguments = capture.0.lock().unwrap();
                for (index, call) in response.calls.iter().enumerate() {
                    assert_eq!(
                        serde_json::from_str::<Value>(&arguments[&(index as u32)]).unwrap(),
                        call.arguments,
                        "{label}"
                    );
                }
            }
        }
    }
    #[derive(Clone, Debug)]
    enum UsageCommand {
        Notice,
        Report([Option<u64>; 4]),
    }
    fn usage_command() -> impl Strategy<Value = UsageCommand> {
        prop_oneof![
            1 => Just(UsageCommand::Notice),
            4 => prop::array::uniform4(prop::option::of(prop_oneof![
                Just(0u64), Just(9_007_199_254_740_991u64), 1u64..100
            ])).prop_map(UsageCommand::Report)
        ]
    }
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]
        #[test]
        fn usage_report_histories_replace_present_buckets_only(
            reports in prop::collection::vec(usage_command(), 1..33),
            early_stop in any::<bool>()
        ) {
            #[derive(Default)]
            struct UsageCapture(std::sync::Mutex<Vec<[Option<u64>;4]>>);
            impl ModelObserver for UsageCapture {
                fn emit(&self, delta: ModelDelta) {
                    if let Some(usage) = delta.usage() {
                        self.0.lock().unwrap().push([Some(usage.input_tokens),Some(usage.output_tokens),usage.cache_read_tokens,usage.cache_write_tokens]);
                    }
                }
            }
            let capture = UsageCapture::default();
            let mut stream = MessagesStream::try_new("test".into()).unwrap();
            let mut expected = [Some(5),Some(0),Some(2),None];
            stream.feed(event(events()[0].clone()).as_bytes(), &capture).unwrap();
            for value in [
                json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"settled"}}),
                json!({"type":"content_block_stop","index":0})
            ] { stream.feed(event(value).as_bytes(), &capture).unwrap(); }
            if early_stop {
                stream.feed(event(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}})).as_bytes(), &capture).unwrap();
            }
            let mut count = 1;
            for (step, command) in reports.into_iter().enumerate() {
                let value = if let UsageCommand::Report(report) = &command {
                    let mut fields = serde_json::Map::new();
                    for (index, name) in ["input_tokens","output_tokens","cache_read_input_tokens","cache_creation_input_tokens"].into_iter().enumerate() {
                        if let Some(value) = report[index] {
                            expected[index] = Some(value);
                            fields.insert(name.into(),json!(value));
                        }
                    }
                    count += 1;
                    json!({"type":"message_delta","delta":{},"usage":fields})
                } else {
                    json!({"type":"optional_notice"})
                };
                prop_assert!(stream.feed(event(value).as_bytes(), &capture).is_ok(), "step {step}: {command:?}");
                let observed = capture.0.lock().unwrap();
                prop_assert_eq!(observed.len(), count, "step {}", step);
                prop_assert_eq!(observed.last(), Some(&expected), "step {}", step);
                prop_assert!(!stream.is_done(), "usage cannot settle a response at step {step}");
            }
            if !early_stop {
                stream.feed(event(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}})).as_bytes(), &capture).unwrap();
            }
            stream.feed(event(json!({"type":"message_stop"})).as_bytes(), &capture).unwrap();
            let response = stream.finish().unwrap();
            let usage = response.usage.as_ref().unwrap();
            prop_assert_eq!([Some(usage.input_tokens),Some(usage.output_tokens),usage.cache_read_tokens,usage.cache_write_tokens],expected);
        }
        #[test]
        fn arbitrary_transport_partitions_preserve_signed_response(
            sizes in prop::collection::vec(1usize..64,1..24),
            indices in prop::collection::btree_set(0u64..=9_007_199_254_740_991, 2),
            early_reason in any::<bool>(), initial in any::<bool>(), extension in any::<bool>()
        ) {
            let indices: Vec<_> = indices.into_iter().rev().collect();
            let mut values = events();
            for value in &mut values {
                if let Some(index) = value.get("index").and_then(Value::as_u64) {
                    value["index"] = json!(indices[index as usize]);
                }
            }
            if initial { values[5]["content_block"]["input"] = json!({"old":true}); }
            if early_reason { let reason = values.remove(9); values.insert(6, reason); }
            if extension { values.insert(0, json!({"type":"future_notice","index":42})); }
            let wire=format!("\u{feff}: heartbeat\r\n\r\n{}",values.into_iter().map(event).collect::<String>());
            let mut stream=MessagesStream::try_new("test".into()).unwrap();
            let mut offset=0; let mut i=0;
            while offset<wire.len() {
                let end=(offset+sizes[i%sizes.len()]).min(wire.len());
                stream.feed(&wire.as_bytes()[offset..end],&NoModelObserver).unwrap();offset=end;i+=1;
            }
            let response=stream.finish().unwrap();
            prop_assert_eq!(&response.reasoning.as_ref().unwrap().text,"考える🌸");
            prop_assert_eq!(&response.calls[0].arguments,&json!({"path":"a"}));
            prop_assert_eq!(response.usage.as_ref().unwrap().cache_read_tokens,Some(2));
            let replay=serde_json::to_value(&response.replay).unwrap();
            prop_assert_eq!(&replay["blocks"][0]["signature"],"opaque");
        }
    }
    #[test]
    fn wire_identity_and_block_count_have_separate_bounds() {
        let mut stream = MessagesStream::try_new("test".into()).unwrap();
        stream
            .feed(event(events()[0].clone()).as_bytes(), &NoModelObserver)
            .unwrap();
        for index in 0..1024 {
            let start = json!({"type":"content_block_start","index":9_007_199_254_740_991u64 - index,
                "content_block":{"type":"text","text":"a"}});
            stream
                .feed(event(start).as_bytes(), &NoModelObserver)
                .unwrap();
        }
        assert!(matches!(
            stream.feed(
                event(json!({"type":"content_block_start","index":0,
            "content_block":{"type":"text","text":"excess"}}))
                .as_bytes(),
                &NoModelObserver
            ),
            Err(Error::Adapter(_))
        ));
        for index in [json!(-1), json!(1.5), json!(9_007_199_254_740_992u64)] {
            let mut stream = MessagesStream::try_new("test".into()).unwrap();
            stream
                .feed(event(events()[0].clone()).as_bytes(), &NoModelObserver)
                .unwrap();
            assert!(matches!(
                stream.feed(
                    event(json!({"type":"content_block_start","index":index,
                "content_block":{"type":"text","text":"bad"}}))
                    .as_bytes(),
                    &NoModelObserver
                ),
                Err(Error::Adapter(_))
            ));
        }
    }
    #[test]
    fn empty_tool_argument_fragments_do_not_replace_an_empty_object() {
        let mut values = events();
        values[6]["delta"]["partial_json"] = json!("");
        values[7]["delta"]["partial_json"] = json!("");
        let mut stream = MessagesStream::try_new("test".into()).unwrap();
        stream
            .feed(
                values.into_iter().map(event).collect::<String>().as_bytes(),
                &NoModelObserver,
            )
            .unwrap();
        assert_eq!(stream.finish().unwrap().calls[0].arguments, json!({}));
    }
    #[test]
    fn usage_only_deltas_before_and_after_stop_reason_remain_cumulative() {
        let mut values = events();
        values.insert(2, json!({"type":"message_delta","delta":{"stop_reason":null},"usage":{"output_tokens":3}}));
        values.insert(
            values.len() - 1,
            json!({"type":"message_delta","delta":{},"usage":{"output_tokens":11}}),
        );
        let mut stream = MessagesStream::try_new("test".into()).unwrap();
        stream
            .feed(
                values.into_iter().map(event).collect::<String>().as_bytes(),
                &NoModelObserver,
            )
            .unwrap();
        assert_eq!(stream.finish().unwrap().output_tokens, 11);
    }
    #[test]
    fn incomplete_or_illegal_protocol_never_publishes_calls() {
        let valid = events();
        for end in 0..valid.len() {
            let mut stream = MessagesStream::try_new("test".into()).unwrap();
            for event_value in &valid[..end] {
                stream
                    .feed(event(event_value.clone()).as_bytes(), &NoModelObserver)
                    .unwrap();
            }
            assert!(stream.finish().is_err());
        }
        for (index, replacement) in [
            (0, json!({"type":"message_stop"})),
            (
                1,
                json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":"x"}}),
            ),
            (
                3,
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"x"}}),
            ),
            (
                4,
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":9}}),
            ),
            (
                7,
                json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"[]"}}),
            ),
        ] {
            let mut bad = valid.clone();
            bad[index] = replacement;
            let mut stream = MessagesStream::try_new("test".into()).unwrap();
            let result = stream
                .feed(
                    bad.into_iter().map(event).collect::<String>().as_bytes(),
                    &NoModelObserver,
                )
                .and_then(|()| stream.finish());
            assert!(result.is_err(), "mutation {index}");
        }
    }
}
