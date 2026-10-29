use kirin_core::*;
use kirin_model::{encode_messages_request, encode_request};
use proptest::prelude::*;
use serde_json::{Value, json};

#[derive(Debug, Clone)]
enum Command {
    Append { source: u8, format: u8 },
    Switch { chat: bool, target: u8 },
    Reopen,
    RejectOrphan,
}

fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        5 => (0u8..3, 0u8..3).prop_map(|(source, format)| Command::Append { source, format }),
        3 => (any::<bool>(), 0u8..3).prop_map(|(chat, target)| Command::Switch { chat, target }),
        2 => Just(Command::Reopen),
        1 => Just(Command::RejectOrphan),
    ]
}

// The oracle stores source identities and semantic turns, not production replay
// objects or encoded messages. format: native, foreign, or absent metadata.
#[derive(Debug)]
struct Turn {
    source: u8,
    format: u8,
}

fn expected(turns: &[Turn], chat: bool, target: u8) -> Value {
    let mut messages = if chat {
        vec![
            json!({"role":"system","content":"system"}),
            json!({"role":"user","content":"start"}),
        ]
    } else {
        vec![json!({"role":"user","content":[{"type":"text","text":"start"}]})]
    };
    for (n, turn) in turns.iter().enumerate() {
        let before = format!("before-{n}🌸");
        let after = format!("after-{n}");
        let thinking = format!("think-{n}");
        let id = format!("c{n}");
        // Unprojected tool results use their canonical JSON envelope on both routes.
        let result = serde_json::to_string(
            &json!({"content":[{"type":"text","text":format!("ok-{n}")}],"isError":false}),
        )
        .unwrap();
        if chat {
            messages.push(json!({"role":"assistant","content":format!("{before}{after}"),
                "reasoning_content":thinking,
                "tool_calls":[{"id":id,"type":"function","function":{"name":"read","arguments":format!("{{\"n\":{n}}}")}}]}));
            messages.push(json!({"role":"tool","tool_call_id":id,"content":result}));
        } else {
            let tool = json!({"type":"tool_use","id":id,"name":"read","input":{"n":n}});
            let content = if turn.format == 2 {
                vec![
                    json!({"type":"thinking","thinking":thinking}),
                    json!({"type":"text","text":format!("{before}{after}")}),
                    tool,
                ]
            } else {
                let mut reasoning = json!({"type":"thinking","thinking":thinking});
                let native = turn.format == 0 && turn.source == target;
                if native {
                    reasoning["signature"] = json!(format!("secret-sig-{n}"));
                }
                let mut content = vec![
                    json!({"type":"text","text":before}),
                    reasoning,
                    tool,
                    json!({"type":"text","text":after}),
                ];
                if native {
                    content.push(
                        json!({"type":"redacted_thinking","data":format!("secret-data-{n}")}),
                    );
                }
                content
            };
            messages.push(json!({"role":"assistant","content":content}));
            messages.push(
                json!({"role":"user","content":[{"type":"tool_result","tool_use_id":id,
                "content":[{"type":"text","text":result}],"is_error":false}]}),
            );
        }
    }
    json!(messages)
}

fn append(request: ModelRequest, source: u8, format: u8, n: usize) -> ModelRequest {
    let before = format!("before-{n}🌸");
    let after = format!("after-{n}");
    let thinking = format!("think-{n}");
    let call = ToolCall::try_new(ToolCallData {
        id: format!("c{n}"),
        name: "read".into(),
        arguments: json!({"n":n}),
    })
    .unwrap();
    let replay = if format == 2 {
        None
    } else {
        Some(
            AssistantReplay::try_new(AssistantReplayData {
                format: if format == 0 {
                    "messages-v1"
                } else {
                    "foreign-v2"
                }
                .into(),
                model: format!("source{source}"),
                blocks: vec![
                    ReplayBlockData::Text {
                        text: before.clone(),
                    },
                    ReplayBlockData::Reasoning {
                        text: thinking.clone(),
                        signature: Some(format!("secret-sig-{n}")),
                    },
                    ReplayBlockData::ToolCall { call: call.clone() },
                    ReplayBlockData::Text {
                        text: after.clone(),
                    },
                    ReplayBlockData::RedactedReasoning {
                        data: format!("secret-data-{n}"),
                    },
                    ReplayBlockData::Text {
                        text: String::new(),
                    },
                ],
            })
            .unwrap(),
        )
    };
    let mut data = request.into_data();
    data.messages.extend([
        Message::try_new(MessageData::Assistant {
            text: format!("{before}{after}"),
            reasoning: Some(
                ModelReasoning::try_new(ModelReasoningData { text: thinking }).unwrap(),
            ),
            calls: vec![call],
            replay,
        })
        .expect("valid message"),
        Message::try_new(MessageData::Tool {
            call_id: format!("c{n}"),
            result: ToolResult::text(format!("ok-{n}")),
            read_only: true,
        })
        .expect("valid message"),
    ]);
    ModelRequest::try_new(data).unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn route_switches_and_reopens_preserve_durable_replay(commands in prop::collection::vec(command(), 1..25)) {
        let mut request = ModelRequest::try_new(ModelRequestData {
            system: "system".into(), messages: vec![Message::try_new(MessageData::User {text: "start".into()}).expect("valid message")],
            tools: vec![], max_output_tokens: 100,
        }).unwrap();
        let mut turns = Vec::new();
        let mut chat = false;
        let mut target = 0;
        for (step, command) in commands.iter().enumerate() {
            let durable = serde_json::to_value(&request).unwrap();
            match *command {
                Command::Append { source, format } => {
                    request = append(request, source, format, turns.len());
                    turns.push(Turn { source, format });
                }
                Command::Switch { chat: next, target: next_target } => { chat = next; target = next_target; }
                Command::Reopen => {
                    request = serde_json::from_value(durable.clone()).unwrap();
                }
                Command::RejectOrphan => {
                    let mut rejected = request.clone().into_data();
                    rejected.messages.push(Message::try_new(MessageData::Tool { call_id: "orphan".into(), result: ToolResult::text("bad"), read_only: true }).expect("valid message"));
                    prop_assert!(matches!(ModelRequest::try_new(rejected), Err(Error::Invalid(_))));
                }
            }
            if !matches!(command, Command::Append { .. }) {
                prop_assert_eq!(serde_json::to_value(&request).unwrap(), durable, "step {}: {:?}", step, command);
            }
            let before_projection = serde_json::to_value(&request).unwrap();
            let model = format!("source{target}");
            let projected = if chat { encode_request(&model, request.clone()) } else { encode_messages_request(&model, request.clone()) }.unwrap();
            prop_assert_eq!(&projected["messages"], &expected(&turns, chat, target), "step {}: {:?}", step, command);
            prop_assert_eq!(serde_json::to_value(&request).unwrap(), before_projection);
        }
    }
}
