use super::*;
use proptest::prelude::*;
use std::sync::Mutex;

#[derive(Default)]
struct Capture(Mutex<[String; 2]>);
impl ModelObserver for Capture {
    fn emit(&self, delta: ModelDelta) {
        let mut text = self.0.lock().unwrap();
        match &*delta {
            ModelDeltaData::Text { text: fragment } => text[0].push_str(fragment),
            ModelDeltaData::Reasoning { text: fragment } => text[1].push_str(fragment),
            _ => {}
        }
    }
}

fn event(value: Value) -> String {
    format!(
        "event: {}\ndata: {value}\n\n",
        value["type"].as_str().unwrap()
    )
}

fn start(signature: Option<&str>, capture: &Capture) -> MessagesStream {
    let mut stream = MessagesStream::try_new("test".into()).unwrap();
    let mut thinking = json!({"type":"thinking","thinking":"考"});
    if let Some(signature) = signature {
        thinking["signature"] = json!(signature);
    }
    for value in [
        json!({"type":"message_start","message":{"type":"message","role":"assistant",
            "content":[],"stop_reason":null,"usage":{"input_tokens":1,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":9,"content_block":thinking}),
        json!({"type":"content_block_start","index":2,"content_block":{"type":"text","text":"先"}}),
    ] {
        stream.feed(event(value).as_bytes(), capture).unwrap();
    }
    stream
}

fn delta(kind: usize, fragment: &str) -> String {
    let (index, name, field) = match kind {
        0 => (2, "text_delta", "text"),
        1 => (9, "thinking_delta", "thinking"),
        2 => (9, "signature_delta", "signature"),
        _ => unreachable!(),
    };
    event(json!({"type":"content_block_delta","index":index,
        "delta":{"type":name,field:fragment}}))
}

fn finish(mut stream: MessagesStream, capture: &Capture) -> ModelResponse {
    for value in [
        json!({"type":"content_block_stop","index":2}),
        json!({"type":"content_block_stop","index":9}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
        json!({"type":"message_stop"}),
    ] {
        stream.feed(event(value).as_bytes(), capture).unwrap();
    }
    stream.finish().unwrap()
}

fn assert_response(response: &ModelResponse, text: &[String; 3], signature: bool) {
    assert!(response.text == text[0], "settled text differs");
    assert!(
        response.reasoning.as_ref().unwrap().text == text[1],
        "settled reasoning differs"
    );
    let mut thinking = json!({"type":"reasoning","text":text[1]});
    if signature {
        thinking["signature"] = json!(text[2]);
    }
    assert!(
        serde_json::to_value(&response.replay.as_ref().unwrap().blocks).unwrap()
            == json!([thinking, {"type":"text","text":text[0]}]),
        "settled replay differs"
    );
    assert!(response.calls.is_empty());
    assert_eq!(response.finish, ModelFinish::Complete);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn interleaved_unicode_fragments_preserve_content_and_signature(
        initial_signature in any::<bool>(),
        commands in prop::collection::vec((0usize..3, prop::collection::vec(any::<char>(),0..12)
            .prop_map(|chars| chars.into_iter().collect::<String>())), 0..65),
        width in 1usize..33,
    ) {
        let capture = Capture::default();
        let mut stream = start(initial_signature.then_some("seed"), &capture);
        let mut expected = ["先".into(), "考".into(), if initial_signature { "seed".into() } else { String::new() }];
        let mut has_signature = initial_signature;
        for (step, (kind, fragment)) in commands.into_iter().enumerate() {
            expected[kind].push_str(&fragment);
            has_signature |= kind == 2;
            for chunk in delta(kind, &fragment).as_bytes().chunks(width) {
                stream.feed(chunk, &capture).unwrap();
            }
            let observed = capture.0.lock().unwrap();
            prop_assert_eq!(&observed[0], &expected[0], "text at step {}", step);
            prop_assert_eq!(&observed[1], &expected[1], "reasoning at step {}", step);
            prop_assert!(!stream.is_done(), "published before message_stop at step {}", step);
        }
        assert_response(&finish(stream, &capture), &expected, has_signature);
    }
}

#[test]
fn missing_and_empty_signatures_remain_distinct_in_replay() {
    for initial in [None, Some(""), Some("seed")] {
        for fragments in [vec![], vec![""], vec!["考🌸", "", "e\u{301}\0\r\n"]] {
            let capture = Capture::default();
            let mut stream = start(initial, &capture);
            let mut signature = initial.unwrap_or("").to_owned();
            for fragment in &fragments {
                stream
                    .feed(delta(2, fragment).as_bytes(), &capture)
                    .unwrap();
                signature.push_str(fragment);
            }
            assert_response(
                &finish(stream, &capture),
                &["先".into(), "考".into(), signature],
                initial.is_some() || !fragments.is_empty(),
            );
            assert_eq!(*capture.0.lock().unwrap(), ["先", "考"]);
        }
    }
}

#[test]
fn large_fragmented_text_thinking_and_signature_preserve_content() {
    let capture = Capture::default();
    let mut stream = start(None, &capture);
    let fragment = "考🌸é\n".repeat(32);
    let frames: Vec<_> = (0..3).map(|kind| delta(kind, &fragment)).collect();
    let began = std::time::Instant::now();
    for _ in 0..2400 {
        for frame in &frames {
            stream.feed(frame.as_bytes(), &capture).unwrap();
        }
    }
    let response = finish(stream, &capture);
    eprintln!("large Messages stream decode: {:?}", began.elapsed());
    let repeated = fragment.repeat(2400);
    let expected = [format!("先{repeated}"), format!("考{repeated}"), repeated];
    assert_response(&response, &expected, true);
    let observed = capture.0.lock().unwrap();
    assert!(observed[0] == expected[0], "observed text differs");
    assert!(observed[1] == expected[1], "observed reasoning differs");
}
